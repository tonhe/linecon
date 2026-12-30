/*
 * Reading key files without holding up the engine thread, which every session shares.
 *
 * PuTTY reads a login's key file and certificate on that thread, so a file on a drive that is
 * slow or gone would stop every session. forward_lookup.cmake points the calls here instead.
 * A login layer that has files to read is held back until the host program has read them on
 * other threads, and PuTTY then gets their contents from memory. They are read again for each
 * connection, and wiped when the login ends.
 *
 * A file that does not arrive in time counts as one that could not be opened, and the login
 * goes on to its next method.
 *
 * Everything here belongs to the engine thread, apart from what linecon_shim.h says may run on
 * any.
 */
#include <errno.h>

#include "shim_internal.h"
#include "ssh.h"
#include "ssh/bpp.h"
#include "ssh/ppl.h"

/* The limit PuTTY has for a key file, private to its sshpubk.c. */
#define MAX_KEY_FILE_SIZE (262144 * 4 / 3 + 4096)
/* How much of a file PuTTY looks at to tell what kind it is. */
#define KEY_TYPE_SIZE 1024

enum { READ_LIMIT = 30 * TICKSPERSEC };
static int read_limit = READ_LIMIT;

void lc_key_read_limit(int limit) { read_limit = limit > 0 ? limit : READ_LIMIT; }

struct lc_key_read {
    Filename *name;
    LoadedFile *file; /* NULL until it has been read */
    LoadFileStatus status;
    int error; /* errno, for LF_ERROR */
};

/* How many reads are not yet wiped and freed. */
#ifdef _WIN32
static volatile LONG held;
static void count(int by) { InterlockedExchangeAdd(&held, by); }
int lc_key_reads_held(void) { return InterlockedExchangeAdd(&held, 0); }
#else
static int held;
static void count(int by) { __atomic_add_fetch(&held, by, __ATOMIC_SEQ_CST); }
int lc_key_reads_held(void) { return __atomic_load_n(&held, __ATOMIC_SEQ_CST); }
#endif

static lc_key_read *read_new(Filename *name)
{
    lc_key_read *r = snew(lc_key_read);
    memset(r, 0, sizeof(*r));
    r->name = name;
    r->status = LF_ERROR;
    count(1);
    return r;
}

lc_key_read *lc_key_read_new(const char *path) { return read_new(filename_from_str(path)); }

void lc_key_read_run(lc_key_read *r)
{
    FILE *fp = f_open(r->name, "rb", false);
    if (!fp) {
        r->error = errno;
        return;
    }
    /* Otherwise the C library keeps a copy of the key that nothing wipes. */
    setvbuf(fp, NULL, _IONBF, 0);
    r->file = lf_new(MAX_KEY_FILE_SIZE);
    r->status = lf_load_fp(r->file, fp);
    r->error = errno;
    fclose(fp);
}

void lc_key_read_free(lc_key_read *r)
{
    if (!r)
        return;
    if (r->file)
        lf_free(r->file);
    filename_free(r->name);
    sfree(r);
    count(-1);
}

/* PuTTY's loaders, for a file that has been read. `r` is NULL for one that never arrived. */

static bool usable(lc_key_read *r, const char **error)
{
    const char *why;
    if (r && r->status == LF_OK) {
        BinarySource_INIT(r->file, r->file->data, r->file->len);
        return true;
    }
    if (!r)
        why = "reading the file took too long";
    else if (r->status == LF_TOO_BIG)
        why = "file is too large to be a key file";
    else
        why = strerror(r->error);
    if (error)
        *error = why;
    return false;
}

static int read_type(lc_key_read *r)
{
    BinarySource src[1];
    if (!r || r->status == LF_ERROR)
        return SSH_KEYTYPE_UNOPENABLE;
    BinarySource_BARE_INIT(src, r->file->data, min(r->file->len, KEY_TYPE_SIZE));
    return key_type_s(src);
}

int lc_key_openssh_status(lc_key_read *r)
{
    int type = read_type(r);
    int status = 0;
    if (import_possible(type) && import_target_type(type) == SSH_KEYTYPE_SSH2) {
        char *comment = NULL;
        status = usable(r, NULL) &&
            import_encrypted_s(r->name, BinarySource_UPCAST(r->file), type, &comment) ? 2 : 1;
        sfree(comment);
    }
    return status;
}

ssh2_userkey *lc_key_import(lc_key_read *r, const char *passphrase, const char **error)
{
    if (!usable(r, error))
        return NULL;
    return import_ssh2_s(BinarySource_UPCAST(r->file), read_type(r), (char *)passphrase, error);
}

/* Logins. */

typedef struct KeyFile {
    Filename *name;    /* NULL if there is none */
    uint64_t id;       /* 0 unless it is being read */
    lc_key_read *read; /* NULL if it never arrived */
} KeyFile;

typedef struct KeyLoad KeyLoad;
struct KeyLoad {
    KeyLoad *next;
    PacketProtocolLayer *ppl;
    const PacketProtocolLayerVtable *original;
    PacketProtocolLayerVtable vt; /* what the layer has instead */
    KeyFile files[2];
    bool started, ready;
    unsigned long deadline;
};

static KeyLoad *loads;
static uint64_t last_id;
/* The login whose own code is running. */
static KeyLoad *current;

static void load_ready(KeyLoad *load)
{
    load->ready = true;
    expire_timer_context(load);
    queue_idempotent_callback(&load->ppl->ic_process_queue);
    /* PuTTY's main loop decides how long to sleep before it runs the timers. */
    lc_engine_wake();
}

static bool known(const KeyLoad *wanted)
{
    for (KeyLoad *load = loads; load; load = load->next)
        if (load == wanted)
            return true;
    return false;
}

static void out_of_time(void *ctx, unsigned long now)
{
    KeyLoad *load = (KeyLoad *)ctx;
    /* The timer can outlive its login, and another login can have the same address by then. */
    if (!known(load) || load->ready || now != load->deadline)
        return;
    for (size_t i = 0; i < lenof(load->files); i++) {
        KeyFile *f = &load->files[i];
        if (f->id) {
            logeventf(load->ppl->logctx, "Gave up reading \"%s\": it took too long",
                      filename_to_str(f->name));
            lc_shim_key_read_cancel(f->id);
            f->id = 0;
        }
    }
    load_ready(load);
}

static bool still_reading(KeyLoad *load)
{
    for (size_t i = 0; i < lenof(load->files); i++)
        if (load->files[i].id)
            return true;
    return false;
}

static void load_start(KeyLoad *load)
{
    load->started = true;
    for (size_t i = 0; i < lenof(load->files); i++) {
        KeyFile *f = &load->files[i];
        if (f->name) {
            f->id = ++last_id;
            lc_shim_key_read_start(f->id, filename_to_str(f->name),
                                   read_new(filename_copy(f->name)));
        }
    }
    load->deadline = schedule_timer(read_limit, out_of_time, load);
}

void lc_key_read_done(uint64_t id, lc_key_read *r)
{
    for (KeyLoad *load = loads; load; load = load->next) {
        for (size_t i = 0; i < lenof(load->files); i++) {
            if (load->files[i].id == id) {
                load->files[i].id = 0;
                load->files[i].read = r;
                if (!still_reading(load))
                    load_ready(load);
                return;
            }
        }
    }
    lc_key_read_free(r);
}

static void load_process_queue(PacketProtocolLayer *ppl)
{
    KeyLoad *load = container_of(ppl->vt, KeyLoad, vt);
    KeyLoad *outer = current;
    if (!load->started)
        load_start(load);
    /* What the server sends meanwhile stays in the layer's queue. */
    if (!load->ready)
        return;
    current = load;
    load->original->process_queue(ppl);
    /* The layer may be gone by now, and `load` with it. */
    current = outer && known(outer) ? outer : NULL;
}

static void load_free(PacketProtocolLayer *ppl)
{
    KeyLoad *load = container_of(ppl->vt, KeyLoad, vt);
    KeyLoad **p = &loads;
    while (*p != load)
        p = &(*p)->next;
    *p = load->next;
    if (current == load)
        current = NULL;
    expire_timer_context(load);
    ppl->vt = load->original;
    ppl->vt->free(ppl);
    for (size_t i = 0; i < lenof(load->files); i++) {
        KeyFile *f = &load->files[i];
        if (f->id)
            lc_shim_key_read_cancel(f->id);
        lc_key_read_free(f->read);
        if (f->name)
            filename_free(f->name);
    }
    sfree(load);
}

/* Holds a login layer back until these files have been read. */
static PacketProtocolLayer *load_for(PacketProtocolLayer *ppl, Filename *key, Filename *cert)
{
    Filename *names[2] = { key, cert };
    KeyLoad *load;
    if (filename_is_null(key) && (!cert || filename_is_null(cert)))
        return ppl;
    load = snew(KeyLoad);
    memset(load, 0, sizeof(*load));
    for (size_t i = 0; i < lenof(names); i++)
        if (names[i] && !filename_is_null(names[i]))
            load->files[i].name = filename_copy(names[i]);
    load->ppl = ppl;
    load->original = ppl->vt;
    load->vt = *ppl->vt;
    load->vt.process_queue = load_process_queue;
    load->vt.free = load_free;
    ppl->vt = &load->vt;
    load->next = loads;
    loads = load;
    return ppl;
}

PacketProtocolLayer *linecon_userauth_new(
    PacketProtocolLayer *successor_layer, const char *hostname, int port,
    const char *fullhostname, Filename *keyfile, Filename *detached_cert, bool show_banner,
    bool tryagent, bool notrivialauth, const char *default_username, bool change_username,
    bool try_ki_auth, bool try_gssapi_auth, bool try_gssapi_kex_auth, bool gssapi_fwd,
    struct ssh_connection_shared_gss_state *shgss, const char *auth_plugin)
{
    return load_for(
        ssh2_userauth_new(successor_layer, hostname, port, fullhostname, keyfile, detached_cert,
                          show_banner, tryagent, notrivialauth, default_username,
                          change_username, try_ki_auth, try_gssapi_auth, try_gssapi_kex_auth,
                          gssapi_fwd, shgss, auth_plugin),
        keyfile, detached_cert);
}

PacketProtocolLayer *linecon_login1_new(Conf *conf, const char *host, int port,
                                        PacketProtocolLayer *successor_layer)
{
    return load_for(ssh1_login_new(conf, host, port, successor_layer),
                    conf_get_filename(conf, CONF_keyfile), NULL);
}

/* What the login layers call for their files. */

static lc_key_read *loaded(const Filename *name)
{
    for (size_t i = 0; current && i < lenof(current->files); i++) {
        KeyFile *f = &current->files[i];
        if (f->name && filename_equal(f->name, name))
            return f->read;
    }
    return NULL;
}

int linecon_key_type(const Filename *name) { return read_type(loaded(name)); }

bool linecon_ppk_loadpub(const Filename *name, char **algorithm, BinarySink *bs, char **comment,
                         const char **error)
{
    lc_key_read *r = loaded(name);
    return usable(r, error) &&
        ppk_loadpub_s(BinarySource_UPCAST(r->file), algorithm, bs, comment, error);
}

bool linecon_ppk_encrypted(const Filename *name, char **comment)
{
    lc_key_read *r = loaded(name);
    if (usable(r, NULL))
        return ppk_encrypted_s(BinarySource_UPCAST(r->file), comment);
    if (comment)
        *comment = NULL;
    return false;
}

ssh2_userkey *linecon_ppk_load(const Filename *name, const char *passphrase, const char **error)
{
    lc_key_read *r = loaded(name);
    if (usable(r, NULL))
        return ppk_load_s(BinarySource_UPCAST(r->file), passphrase, error);
    *error = "can't open file";
    return NULL;
}

int linecon_rsa1_loadpub(const Filename *name, BinarySink *bs, char **comment,
                         const char **error)
{
    lc_key_read *r = loaded(name);
    return usable(r, error) ?
        rsa1_loadpub_s(BinarySource_UPCAST(r->file), bs, comment, error) : 0;
}

bool linecon_rsa1_encrypted(const Filename *name, char **comment)
{
    lc_key_read *r = loaded(name);
    return usable(r, NULL) && rsa1_encrypted_s(BinarySource_UPCAST(r->file), comment);
}

int linecon_rsa1_load(const Filename *name, RSAKey *key, const char *passphrase,
                      const char **error)
{
    lc_key_read *r = loaded(name);
    return usable(r, error) ?
        rsa1_load_s(BinarySource_UPCAST(r->file), key, passphrase, error) : 0;
}
