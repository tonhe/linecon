/*
 * Seat, LogPolicy and event loop glue around PuTTY's backends.
 *
 * Nothing here touches the wire. PuTTY owns the protocols; this file only
 * turns its callbacks into events and its async prompts into answers that
 * arrive later from the application.
 */
#include <assert.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "putty.h"
#include "ssh.h"
#include "storage.h"
#include "ssh/bpp.h"
#include "ssh/ppl.h"
#include "ssh/transport2.h"

#ifndef _WIN32
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <unistd.h>
#include <sys/types.h>
#include <sys/random.h>
#include <sys/resource.h>
#include <sys/time.h>
#endif

#include "linecon_shim.h"
#include "shim_internal.h"

struct lc_session {
    Seat seat;
    LogPolicy logpolicy;
    void *user;
    Conf *conf;
    LogContext *logctx;
    Backend *backend;
    Ldisc *ldisc;
    lc_session *next;

    bufchain pending_input;
    bool sendok_seen;
    bool closed_reported;
    char *fatal_message;

    prompts_t *prompt;
    SeatPromptResult prompt_result;
    bool prompt_answered;

    void (*dialog_cb)(void *ctx, SeatPromptResult result);
    void *dialog_ctx;
    bool dialog_is_hostkey;
    int hk_question; /* counts the host key questions asked */
    bool hk_saving;  /* accepted, and waiting for the key to be saved */

    /* For telling a dropped SSH connection from one that ended, see
     * connection_dropped. */
    bool far_side_gone;    /* the connection went before anything failed */
    bool question_open;    /* a host key or weak algorithm nobody agreed to */
    lc_ssh_progress progress;
};

static lc_callbacks g_cb;
static lc_session *g_sessions;
static volatile bool g_stop;

/* Filled in around each host key dialog so store_host_key can find its ctx. */
void *lc_shim_cb_ctx(void) { return g_cb.ctx; }

int lc_shim_hostkey_check(const char *host, int port, const char *keytype,
                          const char *key)
{
    return g_cb.hostkey_check(g_cb.ctx, host, port, keytype, key);
}

void lc_shim_hostkey_store(const char *host, int port, const char *keytype,
                           const char *key)
{
    g_cb.hostkey_store(g_cb.ctx, host, port, keytype, key);
}

bool lc_shim_lookup_start(uint64_t id, const char *host, int family)
{
    return g_cb.lookup_start(g_cb.ctx, id, host, family) != 0;
}

void lc_shim_lookup_cancel(uint64_t id) { g_cb.lookup_cancel(g_cb.ctx, id); }

void lc_shim_key_read_start(uint64_t id, const char *path, lc_key_read *read)
{
    g_cb.key_read_start(g_cb.ctx, id, path, read);
}

void lc_shim_key_read_cancel(uint64_t id) { g_cb.key_read_cancel(g_cb.ctx, id); }

static size_t emit(const lc_event *ev) { return g_cb.on_event(ev); }

static void emit_text(lc_session *s, lc_event_kind kind, int arg,
                      const char *text)
{
    lc_event ev;
    memset(&ev, 0, sizeof(ev));
    ev.kind = kind;
    ev.user = s->user;
    ev.arg = arg;
    ev.text = text;
    emit(&ev);
}

/* ---------------------------------------------------------------- Seat -- */

static lc_session *seat_session(Seat *seat)
{
    return container_of(seat, lc_session, seat);
}

static size_t shim_output(Seat *seat, SeatOutputType type, const void *data,
                          size_t len)
{
    lc_session *s = seat_session(seat);
    lc_event ev;
    memset(&ev, 0, sizeof(ev));
    ev.kind = LC_EV_OUTPUT;
    ev.user = s->user;
    ev.data = data;
    ev.len = len;
    ev.arg = (type == SEAT_OUTPUT_STDERR) ? 1 : 0;
    return emit(&ev);
}

static bool shim_eof(Seat *seat) { return true; }

static void shim_sent(Seat *seat, size_t new_sendbuffer)
{
    emit_text(seat_session(seat), LC_EV_SENT, (int)new_sendbuffer, NULL);
}

static size_t shim_banner(Seat *seat, const void *data, size_t len)
{
    return shim_output(seat, SEAT_OUTPUT_STDERR, data, len);
}

static SeatPromptResult shim_get_userpass_input(Seat *seat, prompts_t *p)
{
    lc_session *s = seat_session(seat);

    if (s->prompt == p) {
        /* PuTTY came back after our callback: hand over the final result. */
        if (!s->prompt_answered)
            return SPR_INCOMPLETE;
        p->ldisc_ptr_to_us = NULL;
        s->prompt = NULL;
        s->prompt_answered = false;
        return s->prompt_result;
    }

    size_t n = p->n_prompts;
    const char **texts = snewn(n + 1, const char *);
    unsigned char *echoes = snewn(n + 1, unsigned char);
    for (size_t i = 0; i < n; i++) {
        texts[i] = p->prompts[i]->prompt;
        echoes[i] = p->prompts[i]->echo ? 1 : 0;
    }

    s->prompt = p;
    s->prompt_answered = false;
    if (n > 0)
        s->progress.login_open = true;
    /* PuTTY clears this when it frees the prompts, which through a jump host can come
     * well before we hear the connection has gone. */
    p->ldisc_ptr_to_us = &s->prompt;

    lc_event ev;
    memset(&ev, 0, sizeof(ev));
    ev.kind = LC_EV_PROMPT;
    ev.user = s->user;
    ev.text = p->instruction;
    ev.str1 = p->name;
    ev.arg = p->from_server ? 1 : 0;
    ev.n_prompts = n;
    ev.prompt_text = texts;
    ev.prompt_echo = echoes;
    emit(&ev);

    sfree(texts);
    sfree(echoes);
    return SPR_INCOMPLETE;
}

static void shim_notify_session_started(Seat *seat)
{
    lc_session *s = seat_session(seat);
    s->progress.login_open = false;
    emit_text(s, LC_EV_STARTED, 0, NULL);
}

/*
 * PuTTY's SSH calls this when the far end or the network ended the connection,
 * and before it reports the failure. It also does when it closes the connection
 * itself because the server closed the last channel, and then no failure follows.
 * When PuTTY gives up, or the user says no, the failure comes first or this
 * doesn't come at all.
 */
static void shim_notify_remote_disconnect(Seat *seat)
{
    lc_session *s = seat_session(seat);
    if (!s->fatal_message)
        s->far_side_gone = true;
}

static void shim_connection_fatal(Seat *seat, const char *message)
{
    lc_session *s = seat_session(seat);
    /* Any prompt in flight dies with the connection. If it was already freed, this
     * pointer was cleared at that moment, so it is safe to look through. */
    if (s->prompt)
        s->prompt->ldisc_ptr_to_us = NULL;
    s->prompt = NULL;
    s->dialog_cb = NULL;
    if (!s->fatal_message)
        s->fatal_message = dupstr(message);
    emit_text(s, LC_EV_FATAL, 0, message);
}

static void shim_nonfatal(Seat *seat, const char *message)
{
    emit_text(seat_session(seat), LC_EV_LOG, 0, message);
}

static char *dialog_text_flatten(SeatDialogText *text)
{
    strbuf *sb = strbuf_new();
    for (size_t i = 0; i < text->nitems; i++) {
        SeatDialogTextItem *item = &text->items[i];
        switch (item->type) {
          case SDT_PROMPT:
          case SDT_BATCH_ABORT:
          case SDT_TITLE:
            break; /* UI wording belongs to the application */
          case SDT_MORE_INFO_KEY:
            put_fmt(sb, "%s: ", item->text);
            break;
          default:
            put_fmt(sb, "%s\n", item->text);
            break;
        }
    }
    return strbuf_to_str(sb);
}

static SeatPromptResult shim_confirm_ssh_host_key(
    Seat *seat, const char *host, int port, const char *keytype, char *keystr,
    SeatDialogText *text, HelpCtx helpctx,
    void (*callback)(void *ctx, SeatPromptResult result), void *ctx)
{
    lc_session *s = seat_session(seat);
    s->dialog_cb = callback;
    s->dialog_ctx = ctx;
    s->dialog_is_hostkey = true;
    s->question_open = true;
    s->hk_question++;
    s->hk_saving = false;

    char *flat = dialog_text_flatten(text);
    lc_event ev;
    memset(&ev, 0, sizeof(ev));
    ev.kind = LC_EV_HOSTKEY;
    ev.user = s->user;
    ev.text = flat;
    ev.str1 = keytype;
    ev.str2 = keystr;
    ev.host = host;
    ev.arg = port;
    ev.question = s->hk_question;
    emit(&ev);
    sfree(flat);
    return SPR_INCOMPLETE;
}

static SeatPromptResult shim_confirm_weak(
    Seat *seat, SeatDialogText *text,
    void (*callback)(void *ctx, SeatPromptResult result), void *ctx)
{
    lc_session *s = seat_session(seat);
    s->dialog_cb = callback;
    s->dialog_ctx = ctx;
    s->dialog_is_hostkey = false;
    s->question_open = true;
    char *flat = dialog_text_flatten(text);
    emit_text(s, LC_EV_WEAK_CRYPTO, 0, flat);
    sfree(flat);
    return SPR_INCOMPLETE;
}

static const SeatDialogPromptDescriptions *shim_prompt_descriptions(Seat *seat)
{
    static const SeatDialogPromptDescriptions descs = {
        /* These finish PuTTY's sentences, so they name our actual buttons. */
        .hk_accept_action = "choose Trust and remember",
        .hk_connect_once_action = "choose Connect once",
        .hk_cancel_action = "choose Cancel",
        .hk_cancel_action_Participle = "Choosing Cancel",
        .weak_accept_action = "allow it",
        .weak_cancel_action = "cancel",
    };
    return &descs;
}

static bool shim_is_utf8(Seat *seat) { return true; }

static void shim_echoedit_update(Seat *seat, bool echoing, bool editing)
{
    emit_text(seat_session(seat), LC_EV_ECHOEDIT,
              (echoing ? 1 : 0) | (editing ? 2 : 0), NULL);
}

static bool shim_interactive(Seat *seat) { return true; }
static bool shim_verbose(Seat *seat) { return false; }

static StripCtrlChars *shim_stripctrl_new(Seat *seat, BinarySink *bs_out,
                                          SeatInteractionContext sic)
{
    return NULL;
}

static const SeatVtable shim_seat_vt = {
    .output = shim_output,
    .eof = shim_eof,
    .sent = shim_sent,
    .banner = shim_banner,
    .get_userpass_input = shim_get_userpass_input,
    .notify_session_started = shim_notify_session_started,
    .notify_remote_exit = nullseat_notify_remote_exit,
    .notify_remote_disconnect = shim_notify_remote_disconnect,
    .connection_fatal = shim_connection_fatal,
    .nonfatal = shim_nonfatal,
    .update_specials_menu = nullseat_update_specials_menu,
    .get_ttymode = nullseat_get_ttymode,
    .set_busy_status = nullseat_set_busy_status,
    .confirm_ssh_host_key = shim_confirm_ssh_host_key,
    .confirm_weak_crypto_primitive = shim_confirm_weak,
    .confirm_weak_cached_hostkey = shim_confirm_weak,
    .prompt_descriptions = shim_prompt_descriptions,
    .is_utf8 = shim_is_utf8,
    .echoedit_update = shim_echoedit_update,
    .get_display = nullseat_get_display,
    .get_windowid = nullseat_get_windowid,
    .get_window_pixel_size = nullseat_get_window_pixel_size,
    .stripctrl_new = shim_stripctrl_new,
    .set_trust_status = nullseat_set_trust_status,
    .can_set_trust_status = nullseat_can_set_trust_status_no,
    .has_mixed_input_stream = nullseat_has_mixed_input_stream_no,
    .verbose = shim_verbose,
    .interactive = shim_interactive,
    .get_cursor_position = nullseat_get_cursor_position,
};

/* ----------------------------------------------------------- LogPolicy -- */

/*
 * Whether a login is under way, and whether the remote command has ended. PuTTY
 * tells its seat neither, only its event log. A jump host's lines come with
 * "proxy: " in front, once for each jump host they pass through.
 */
void lc_follow_ssh_log(lc_ssh_progress *p, const char *line)
{
    static const char *const tries[] = {
        "Trying Pageant key #", "Trying public key \"", "Trying gssapi-",
        "Attempting GSSAPI authentication", "Offered public key",
        "Sent public key signature", "Sent password",
    };
    static const char *const ends[] = {
        "Session sent command exit status ", "Server sent command exit status ",
        "Session exited on ",
    };

    int jumps = 0;
    const char *said = line;
    while (strstartswith(said, "proxy: ")) {
        said += strlen("proxy: ");
        jumps++;
    }

    for (size_t i = 0; i < lenof(tries); i++)
        if (strstartswith(said, tries[i]))
            p->login_open = true;
    if (!strcmp(said, "Access granted") ||
        !strcmp(said, "Authentication successful")) {
        /* A jump host can put its own words in these lines, so once it has let
         * us in they say nothing about the login beyond it. */
        if (jumps == 0 || (jumps == 1 && !p->jump_login_done))
            p->login_open = false;
        if (jumps == 1)
            p->jump_login_done = true;
    }
    if (jumps == 0)
        for (size_t i = 0; i < lenof(ends); i++)
            if (strstartswith(said, ends[i]))
                p->exit_status_seen = true;
}

static void shim_lp_eventlog(LogPolicy *lp, const char *event)
{
    lc_session *s = container_of(lp, lc_session, logpolicy);
    lc_follow_ssh_log(&s->progress, event);
    emit_text(s, LC_EV_LOG, 0, event);
}

static int shim_lp_askappend(LogPolicy *lp, Filename *filename,
                             void (*callback)(void *ctx, int result),
                             void *ctx)
{
    return 2; /* append; PuTTY logging is off, the application writes logs */
}

static void shim_lp_logging_error(LogPolicy *lp, const char *event)
{
    shim_lp_eventlog(lp, event);
}

static const LogPolicyVtable shim_lp_vt = {
    .eventlog = shim_lp_eventlog,
    .askappend = shim_lp_askappend,
    .logging_error = shim_lp_logging_error,
    .verbose = null_lp_verbose_no,
};

/* ------------------------------------------------------------ Sessions -- */

#ifndef _WIN32
/*
 * PuTTY's unix/noise.c, replaced. Its noise_get_heavy runs `ps -axu` and
 * `ls -al /tmp` on top of reading the system's random source, and listing a
 * large /tmp takes seconds on the engine thread. These definitions live in
 * this file because its object is always linked: the linker then never pulls
 * noise.o out of PuTTY's sshclient library. A copy in its own file could lose
 * to noise.o, or clash with it.
 */
static bool os_random(unsigned char *buf, size_t len)
{
    if (getentropy(buf, len) == 0)
        return true;
    int fd = open("/dev/urandom", O_RDONLY | O_CLOEXEC);
    if (fd < 0)
        return false;
    size_t got = 0;
    while (got < len) {
        ssize_t ret = read(fd, buf + got, len - got);
        if (ret < 0 && errno == EINTR)
            continue;
        if (ret <= 0) {
            close(fd);
            return false;
        }
        got += (size_t)ret;
    }
    close(fd);
    return true;
}

static bool noise_from_command(const char *cmd, void (*func)(void *, int))
{
    char buf[512];
    FILE *fp = popen(cmd, "r");
    if (!fp)
        return false;
    size_t ret;
    while ((ret = fread(buf, 1, sizeof(buf), fp)) > 0)
        func(buf, (int)ret);
    pclose(fp);
    return true;
}

void noise_get_heavy(void (*func)(void *, int))
{
    unsigned char buf[32];
    if (os_random(buf, sizeof(buf))) {
        func(buf, sizeof(buf));
        smemclr(buf, sizeof(buf));
    } else {
        /* No system random source: PuTTY's own fallback, slow as it is. */
        bool ps = noise_from_command("ps -axu 2>/dev/null", func);
        bool ls = noise_from_command("ls -al /tmp 2>/dev/null", func);
        if (!ps && !ls) {
            fprintf(stderr, "linecon: no source of entropy\n");
            exit(1);
        }
    }
    read_random_seed(func);
}

/* The rest is PuTTY's own, unchanged. */
void noise_regular(void)
{
    int fd;
    int ret;
    char buf[512];
    struct rusage rusage;

    if ((fd = open("/proc/meminfo", O_RDONLY)) >= 0) {
        while ((ret = read(fd, buf, sizeof(buf))) > 0)
            random_add_noise(NOISE_SOURCE_MEMINFO, buf, ret);
        close(fd);
    }
    if ((fd = open("/proc/stat", O_RDONLY)) >= 0) {
        while ((ret = read(fd, buf, sizeof(buf))) > 0)
            random_add_noise(NOISE_SOURCE_STAT, buf, ret);
        close(fd);
    }
    getrusage(RUSAGE_SELF, &rusage);
    random_add_noise(NOISE_SOURCE_RUSAGE, &rusage, sizeof(rusage));
}

void noise_ultralight(NoiseSourceId id, unsigned long data)
{
    struct timeval tv;
    gettimeofday(&tv, NULL);
    random_add_noise(NOISE_SOURCE_TIME, &tv, sizeof(tv));
    random_add_noise(id, &data, sizeof(data));
}

uint64_t prng_reseed_time_ms(void)
{
    struct timeval tv;
    gettimeofday(&tv, NULL);
    return tv.tv_sec * 1000 + tv.tv_usec / 1000;
}
#endif

/*
 * Hold PuTTY's random pool for the rest of the process once something has built
 * it. Each SSH session takes and drops a reference, and when the count falls to
 * zero the pool is freed, so the next connect or key conversion builds it again.
 * Building it runs on the engine thread, so every open session stops reading
 * and writing meanwhile. With this hold it is built once, and only in a run
 * that needs it. Call while a reference is still held.
 */
static bool g_random_held;
static void hold_random_pool(void)
{
    if (!g_random_held && random_active > 0) {
        random_ref();
        g_random_held = true;
    }
}

/*
 * Keep the system's Kerberos library open once an SSH session needs it. PuTTY
 * opens it for each connection and closes it afterwards, but the library keeps
 * its last error text for each thread, and closing it while the engine thread
 * lives on loses that memory every time. These are the names PuTTY opens. It
 * never closes the library on Windows, so nothing is needed there.
 */
static void hold_kerberos_library(void)
{
#ifndef _WIN32
    static bool held;
    if (held)
        return;
    held = true;
    static const char *const names[] = {
        "libgssapi.so.2", "libgssapi_krb5.so.2", "libgss.so.1",
    };
    for (size_t i = 0; i < lenof(names); i++)
        (void)dlopen(names[i], RTLD_LAZY);
#endif
}

lc_session *lc_session_open(const lc_setting *settings, size_t n, void *user,
                            char **error_out)
{
    /* Keys prefixed "Jump." describe the jump host's own connection. */
    static const char jump_prefix[] = "Jump.";
    size_t prefix_len = sizeof(jump_prefix) - 1;
    lc_setting *own = snewn(n + 1, lc_setting);
    lc_setting *jump = snewn(n + 1, lc_setting);
    size_t n_own = 0, n_jump = 0;
    const char *proxy_host = NULL;
    for (size_t i = 0; i < n; i++) {
        if (!strncmp(settings[i].key, jump_prefix, prefix_len)) {
            jump[n_jump].key = settings[i].key + prefix_len;
            jump[n_jump++].value = settings[i].value;
        } else {
            if (!strcmp(settings[i].key, "ProxyHost"))
                proxy_host = settings[i].value;
            own[n_own++] = settings[i];
        }
    }
    if (n_jump && proxy_host)
        lc_set_jump_session(proxy_host, lc_settings_from_kv(jump, n_jump));

    settings_r *sr = lc_settings_from_kv(own, n_own);
    sfree(own);
    sfree(jump);
    Conf *conf = conf_new();
    load_open_settings(sr, conf);
    /* PuTTY does not save this option, so its settings loader cannot set it. */
    if (read_setting_i(sr, "Linecon.Subsystem", 0))
        conf_set_bool(conf, CONF_ssh_subsys, true);
    lc_settings_free(sr);

    *error_out = NULL;

    const struct BackendVtable *vt =
        backend_vt_from_proto(conf_get_int(conf, CONF_protocol));
    if (!vt) {
        *error_out = dupstr("protocol not available in this build");
        conf_free(conf);
        return NULL;
    }

    lc_session *s = snew(lc_session);
    memset(s, 0, sizeof(*s));
    s->seat.vt = &shim_seat_vt;
    s->logpolicy.vt = &shim_lp_vt;
    s->user = user;
    s->conf = conf;
    bufchain_init(&s->pending_input);
    s->logctx = log_init(&s->logpolicy, conf);

    /* Link first: PuTTY can call back into the seat during backend_init. */
    s->next = g_sessions;
    g_sessions = s;

    char *realhost = NULL;
    const char *host = conf_get_str(conf, CONF_host);
    if (conf_get_int(conf, CONF_protocol) == PROT_SERIAL)
        host = conf_get_str(conf, CONF_serline);
    char *error = backend_init(vt, &s->seat, &s->backend, s->logctx, conf,
                               host, conf_get_int(conf, CONF_port), &realhost,
                               conf_get_bool(conf, CONF_tcp_nodelay),
                               conf_get_bool(conf, CONF_tcp_keepalives));
    sfree(realhost);
    /* An SSH backend holds the pool from here, even when it failed. */
    hold_random_pool();
    if (g_random_held)
        hold_kerberos_library();
    if (error) {
        /*
         * Every backend sets its handle before it can fail, and a socket that
         * failed synchronously still has a callback queued that would call
         * our seat. Freeing the backend cancels it, so do that before the
         * seat goes away.
         */
        *error_out = error;
        lc_session_close(s);
        return NULL;
    }

    s->ldisc = ldisc_create(conf, NULL, s->backend, &s->seat);
    return s;
}

/* The serial backends always say they are connected. Once the device has gone they
 * do have an exit code. */
static bool still_connected(Backend *backend)
{
    if (backend->vt->protocol == PROT_SERIAL && backend_exitcode(backend) >= 0)
        return false;
    return backend_connected(backend);
}

/*
 * Backends null their socket when the peer closes, and several then dereference
 * it unconditionally. Commands from the application can arrive after that, so
 * everything that reaches a backend goes through this check.
 */
static bool session_live(lc_session *s)
{
    return s->backend && still_connected(s->backend);
}

static void flush_pending_input(lc_session *s)
{
    if (!session_live(s) || !backend_sendok(s->backend))
        return;
    while (bufchain_size(&s->pending_input) > 0) {
        ptrlen chunk = bufchain_prefix(&s->pending_input);
        backend_send(s->backend, chunk.ptr, chunk.len);
        bufchain_consume(&s->pending_input, chunk.len);
    }
}

void lc_session_send(lc_session *s, const void *data, size_t len)
{
    if (!session_live(s))
        return;
    bufchain_add(&s->pending_input, data, len);
    flush_pending_input(s);
}

void lc_session_size(lc_session *s, int cols, int rows)
{
    if (session_live(s))
        backend_size(s->backend, cols, rows);
}

int lc_session_special(lc_session *s, int code, int arg)
{
    if (!session_live(s))
        return 0;
    SessionSpecialCode sc;
    switch (code) {
      case LC_SPECIAL_BREAK: sc = SS_BRK; break;
      case LC_SPECIAL_EOF: sc = SS_EOF; break;
      case LC_SPECIAL_PING: sc = SS_PING; break;
      case LC_SPECIAL_REKEY: sc = SS_REKEY; break;
      default: return 0;
    }
    backend_special(s->backend, sc, arg);
    return 1;
}

void lc_session_unthrottle(lc_session *s, size_t backlog)
{
    if (session_live(s))
        backend_unthrottle(s->backend, backlog);
}

static void finish_prompt(lc_session *s, SeatPromptResult spr)
{
    prompts_t *p = s->prompt;
    s->prompt_result = spr;
    s->prompt_answered = true;
    if (p->callback)
        queue_toplevel_callback(p->callback, p->callback_ctx);
}

/* An answer can arrive after PuTTY has freed the layer that asked. Through a jump host
 * the failure is only queued, so let it land first, and treat a finished connection as
 * having no one left to answer. */
static void settle(lc_session *s)
{
    while (toplevel_callback_pending())
        run_toplevel_callbacks();
    if (s->dialog_cb && s->backend && backend_exitcode(s->backend) >= 0)
        s->dialog_cb = NULL;
}

void lc_session_answer_prompt(lc_session *s, const char *const *answers,
                              size_t n)
{
    settle(s);
    if (!s->prompt || s->prompt_answered)
        return;
    prompts_t *p = s->prompt;
    for (size_t i = 0; i < p->n_prompts && i < n; i++)
        prompt_set_result(p->prompts[i], answers[i]);
    finish_prompt(s, SPR_OK);
}

void lc_session_cancel_prompt(lc_session *s)
{
    settle(s);
    if (!s->prompt || s->prompt_answered)
        return;
    finish_prompt(s, SPR_USER_ABORT);
}

static bool hostkey_question_open(lc_session *s, int question)
{
    settle(s);
    return s->dialog_cb && s->dialog_is_hostkey && s->hk_question == question;
}

static void finish_hostkey(lc_session *s, SeatPromptResult spr)
{
    void (*cb)(void *, SeatPromptResult) = s->dialog_cb;
    s->dialog_cb = NULL;
    s->hk_saving = false;
    if (spr.kind == SPRK_OK)
        s->question_open = false;
    cb(s->dialog_ctx, spr);
}

int lc_session_hostkey_checked(lc_session *s, int question, int known)
{
    if (!hostkey_question_open(s, question))
        return 0;
    if (!known)
        return 1;
    finish_hostkey(s, SPR_OK);
    return 0;
}

int lc_session_answer_hostkey(lc_session *s, int question, int verdict)
{
    if (!hostkey_question_open(s, question))
        return 0;
    if (verdict == 2) {
        bool first = !s->hk_saving;
        s->hk_saving = true;
        return first;
    }
    finish_hostkey(s, verdict ? SPR_OK : SPR_USER_ABORT);
    return 0;
}

void lc_session_hostkey_saved(lc_session *s, int question)
{
    if (hostkey_question_open(s, question) && s->hk_saving)
        finish_hostkey(s, SPR_OK);
}

void lc_session_answer_weak(lc_session *s, int accept)
{
    settle(s);
    void (*cb)(void *, SeatPromptResult) = s->dialog_cb;
    if (!cb || s->dialog_is_hostkey)
        return;
    s->dialog_cb = NULL;
    if (accept)
        s->question_open = false;
    cb(s->dialog_ctx, accept ? SPR_OK : SPR_USER_ABORT);
}

void lc_session_close(lc_session *s)
{
    for (lc_session **pp = &g_sessions; *pp; pp = &(*pp)->next) {
        if (*pp == s) {
            *pp = s->next;
            break;
        }
    }
    s->prompt = NULL;
    s->dialog_cb = NULL;
    if (s->ldisc)
        ldisc_free(s->ldisc);
    if (s->backend) {
        /*
         * A connection through a proxy lends the backend's seat to the proxy
         * while it negotiates. The telnet backend frees that loan before it
         * closes the proxy socket, and the socket then hands the seat back
         * through memory that is gone. Returning it first makes both steps
         * harmless. After negotiation the seat is already back, so this does
         * nothing.
         */
        if (s->backend->interactor)
            interactor_return_seat(s->backend->interactor);
        backend_free(s->backend);
    }
    if (s->logctx)
        log_free(s->logctx);
    bufchain_clear(&s->pending_input);
    conf_free(s->conf);
    sfree(s->fatal_message);
    sfree(s);
}

/*
 * A server that hangs up while a host key or weak algorithm question is open.
 * PuTTY notes the end of the input but reports it only once every packet that
 * came before has been dealt with. The packets wait for the answer, and nothing
 * looks again after it, so the session would stay open for good. No answer can
 * save the connection, so it ends here, with PuTTY's own words for it.
 *
 * Only SSH-2 needs this. In SSH-1 the end of the input is reported at once.
 */
static void end_question_if_hung_up(lc_session *s)
{
    if (s->dialog_cb != ssh2_transport_dialog_callback)
        return;
    /* The layer that asked may be gone already, as when an answer arrives. */
    settle(s);
    if (s->dialog_cb != ssh2_transport_dialog_callback)
        return;
    struct ssh2_transport_state *transport = s->dialog_ctx;
    BinaryPacketProtocol *bpp = transport->ppl.bpp;
    if (!bpp->input_eof)
        return;
    /* A jump host's failure reaches this session later, and this frees the
     * layer now. */
    s->dialog_cb = NULL;
    ssh_remote_error(bpp->ssh, "Remote side unexpectedly closed network "
                     "connection");
}

/* Whether the server said goodbye, ours or a jump host's. PuTTY reports it as
 * it does a lost connection, apart from the words. */
static bool server_said_goodbye(lc_session *s)
{
    static const char jump[] = "fatal error in proxy SSH connection: ";
    const char *said = s->fatal_message;
    if (!said)
        return false;
    while (strstartswith(said, jump))
        said += strlen(jump);
    return strstartswith(said, "Remote side sent disconnect message");
}

/*
 * Whether an SSH connection was lost, rather than ended by the server, the user
 * or PuTTY. PuTTY gives them all an exit code. One lost in the middle of a login
 * or a question doesn't count: connecting again by itself would try a password
 * the server may have refused, or ask the question again.
 *
 * A lost connection always has a failure message. Without one the server closed
 * the session, and not every server gives an exit status when it does.
 */
static bool connection_dropped(lc_session *s)
{
    return s->far_side_gone && s->fatal_message && !s->progress.exit_status_seen &&
        !s->question_open && !s->progress.login_open && !server_said_goodbye(s);
}

/* Runs each time round the loop: report sendok and closure transitions. */
static void scan_sessions(void)
{
    lc_shim_wake_ended_connections();
    lc_session *next;
    for (lc_session *s = g_sessions; s; s = next) {
        next = s->next;
        if (!s->backend)
            continue;
        end_question_if_hung_up(s);
        if (!s->sendok_seen && backend_sendok(s->backend)) {
            s->sendok_seen = true;
            emit_text(s, LC_EV_SENDOK, 0, NULL);
            flush_pending_input(s);
        }
        if (!s->closed_reported && !still_connected(s->backend)) {
            s->closed_reported = true;
            lc_event ev;
            memset(&ev, 0, sizeof(ev));
            ev.kind = LC_EV_CLOSED;
            ev.user = s->user;
            ev.arg = backend_exitcode(s->backend);
            ev.text = s->fatal_message;
            ev.dropped = connection_dropped(s);
            emit(&ev);
        }
    }
}

/* ---------------------------------------------------------- Event loop -- */

#ifdef _WIN32

static HANDLE g_wake_event;

static int platform_wake_init(void)
{
    g_wake_event = CreateEvent(NULL, FALSE, FALSE, NULL);
    return g_wake_event != NULL ? 0 : -1;
}

void lc_engine_wake(void) { SetEvent(g_wake_event); }

static bool loop_pre(void *ctx, const HANDLE **extra, size_t *n_extra)
{
    scan_sessions();
    *extra = &g_wake_event;
    *n_extra = 1;
    return !g_stop;
}

static bool loop_post(void *ctx, size_t extra_handle_index)
{
    g_cb.on_drain(g_cb.ctx);
    run_toplevel_callbacks();
    scan_sessions();
    return !g_stop;
}

void lc_engine_run(void)
{
    cli_main_loop(loop_pre, loop_post, NULL);
}

#else /* unix */

static int g_wake_pipe[2] = {-1, -1};

static int platform_wake_init(void)
{
    if (pipe(g_wake_pipe) < 0)
        return -1;
    for (int i = 0; i < 2; i++) {
        fcntl(g_wake_pipe[i], F_SETFL,
              fcntl(g_wake_pipe[i], F_GETFL) | O_NONBLOCK);
        fcntl(g_wake_pipe[i], F_SETFD, FD_CLOEXEC);
    }
    return 0;
}

void lc_engine_wake(void)
{
    char c = 'x';
    /* A full pipe already means a wakeup is pending. */
    if (write(g_wake_pipe[1], &c, 1) < 0 && errno != EAGAIN)
        return;
}

static bool loop_setup(void *ctx, pollwrapper *pw)
{
    scan_sessions();
    pollwrap_add_fd_rwx(pw, g_wake_pipe[0], SELECT_R);
    return !g_stop;
}

static void loop_check(void *ctx, pollwrapper *pw)
{
    if (pollwrap_check_fd_rwx(pw, g_wake_pipe[0], SELECT_R)) {
        char buf[64];
        while (read(g_wake_pipe[0], buf, sizeof(buf)) > 0)
            ;
    }
    g_cb.on_drain(g_cb.ctx);
}

static bool loop_continue(void *ctx, bool found_any_fd, bool ran_any_callback)
{
    scan_sessions();
    return !g_stop;
}

void lc_engine_run(void)
{
    cli_main_loop(loop_setup, loop_check, loop_continue, NULL);
}

#endif

int lc_engine_init(const lc_callbacks *cb)
{
    g_cb = *cb;
#ifdef _WIN32
    dll_hijacking_protection();
#endif
    enable_dit();
    if (platform_wake_init() < 0)
        return -1;
    sk_init();
#ifndef _WIN32
    uxsel_init();
#endif
    return 0;
}

void lc_engine_stop(void)
{
    g_stop = true;
    lc_engine_wake();
}

int lc_random_pool_live(void) { return random_active > 0; }

void lc_free_string(char *s) { sfree(s); }

/*
 * These replace PuTTY's utils/version.c, whose build placeholder would otherwise
 * be sent to every device as our SSH version string. Devices log that string.
 */
const char ver[] = "linecon0 " LINECON_VERSION;
const char sshver[] = "linecon_" LINECON_VERSION;

/* ------------------------------------------- Things PuTTY expects of us -- */

const unsigned cmdline_tooltype = 0;

void cmdline_error(const char *fmt, ...)
{
    va_list ap;
    va_start(ap, fmt);
    vfprintf(stderr, fmt, ap);
    va_end(ap);
    fputc('\n', stderr);
    abort();
}

char *platform_default_s(const char *name)
{
#ifndef _WIN32
    if (!strcmp(name, "SerialLine"))
        return dupstr("/dev/ttyS0");
#else
    if (!strcmp(name, "SerialLine"))
        return dupstr("COM1");
#endif
    return NULL;
}

bool platform_default_b(const char *name, bool def) { return def; }
int platform_default_i(const char *name, int def) { return def; }
FontSpec *platform_default_fontspec(const char *name)
{
#ifndef _WIN32
    return fontspec_new_default();
#else
    return fontspec_new("", false, 0, 0);
#endif
}
Filename *platform_default_filename(const char *name)
{
    return filename_from_str("");
}

const bool share_can_be_downstream = true;
const bool share_can_be_upstream = true;

void lc_key_convert_prepare(unsigned char salt[LC_KEY_SALT_LEN])
{
    /* The random pool is engine-thread state, so the salt is drawn here. */
    random_ref();
    hold_random_pool();
    random_read(salt, LC_KEY_SALT_LEN);
    random_unref();

    /*
     * PuTTY builds each elliptic curve, and picks each AES and SHA
     * implementation, on first use, writing to statics with no lock.
     * Each curve also finishes setting up its square roots the first time
     * it reads a point from its compressed form. Do all of that now, by
     * reading each curve's base point, so a conversion on another thread
     * only reads them.
     */
    static const unsigned char ed25519_base[] = {
        0x58, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66,
        0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66,
        0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66,
    };
    static const unsigned char ed448_base[] = {
        0x14, 0xfa, 0x30, 0xf2, 0x5b, 0x79, 0x08, 0x98, 0xad, 0xc8, 0xd7,
        0x4e, 0x2c, 0x13, 0xbd, 0xfd, 0xc4, 0x39, 0x7c, 0xe6, 0x1c, 0xff,
        0xd3, 0x3a, 0xd7, 0xc2, 0xa0, 0x05, 0x1e, 0x9c, 0x78, 0x87, 0x40,
        0x98, 0xa3, 0x6c, 0x73, 0x73, 0xea, 0x4b, 0x62, 0xc7, 0xc9, 0x56,
        0x37, 0x20, 0x76, 0x88, 0x24, 0xbc, 0xb6, 0x6e, 0x71, 0x46, 0x3f,
        0x69, 0x00,
    };
    static const unsigned char p256_base[] = {
        0x03, 0x6b, 0x17, 0xd1, 0xf2, 0xe1, 0x2c, 0x42, 0x47, 0xf8, 0xbc,
        0xe6, 0xe5, 0x63, 0xa4, 0x40, 0xf2, 0x77, 0x03, 0x7d, 0x81, 0x2d,
        0xeb, 0x33, 0xa0, 0xf4, 0xa1, 0x39, 0x45, 0xd8, 0x98, 0xc2, 0x96,
    };
    static const unsigned char p384_base[] = {
        0x03, 0xaa, 0x87, 0xca, 0x22, 0xbe, 0x8b, 0x05, 0x37, 0x8e, 0xb1,
        0xc7, 0x1e, 0xf3, 0x20, 0xad, 0x74, 0x6e, 0x1d, 0x3b, 0x62, 0x8b,
        0xa7, 0x9b, 0x98, 0x59, 0xf7, 0x41, 0xe0, 0x82, 0x54, 0x2a, 0x38,
        0x55, 0x02, 0xf2, 0x5d, 0xbf, 0x55, 0x29, 0x6c, 0x3a, 0x54, 0x5e,
        0x38, 0x72, 0x76, 0x0a, 0xb7,
    };
    static const unsigned char p521_base[] = {
        0x02, 0x00, 0xc6, 0x85, 0x8e, 0x06, 0xb7, 0x04, 0x04, 0xe9, 0xcd,
        0x9e, 0x3e, 0xcb, 0x66, 0x23, 0x95, 0xb4, 0x42, 0x9c, 0x64, 0x81,
        0x39, 0x05, 0x3f, 0xb5, 0x21, 0xf8, 0x28, 0xaf, 0x60, 0x6b, 0x4d,
        0x3d, 0xba, 0xa1, 0x4b, 0x5e, 0x77, 0xef, 0xe7, 0x59, 0x28, 0xfe,
        0x1d, 0xc1, 0x27, 0xa2, 0xff, 0xa8, 0xde, 0x33, 0x48, 0xb3, 0xc1,
        0x85, 0x6a, 0x42, 0x9b, 0xf9, 0x7e, 0x7e, 0x31, 0xc2, 0xe5, 0xbd,
        0x66,
    };
    static const struct {
        const ssh_keyalg *alg;
        const char *curve_name; /* NULL for the Edwards curves */
        const unsigned char *point;
        size_t len;
    } curves[] = {
        { &ssh_ecdsa_nistp256, "nistp256", p256_base, sizeof(p256_base) },
        { &ssh_ecdsa_nistp384, "nistp384", p384_base, sizeof(p384_base) },
        { &ssh_ecdsa_nistp521, "nistp521", p521_base, sizeof(p521_base) },
        { &ssh_ecdsa_ed25519, NULL, ed25519_base, sizeof(ed25519_base) },
        { &ssh_ecdsa_ed448, NULL, ed448_base, sizeof(ed448_base) },
    };
    static bool curves_ready = false;
    for (size_t i = 0; !curves_ready && i < lenof(curves); i++) {
        strbuf *blob = strbuf_new();
        put_stringz(blob, curves[i].alg->ssh_id);
        if (curves[i].curve_name)
            put_stringz(blob, curves[i].curve_name);
        put_string(blob, curves[i].point, curves[i].len);
        ssh_key *key = ssh_key_new_pub(curves[i].alg, ptrlen_from_strbuf(blob));
        assert(key != NULL);
        if (key)
            ssh_key_free(key);
        strbuf_free(blob);
    }
    curves_ready = true;
    static const ssh_cipheralg *const ciphers[] = {
        &ssh_aes128_sdctr, &ssh_aes192_sdctr, &ssh_aes256_sdctr,
        &ssh_aes128_cbc, &ssh_aes192_cbc, &ssh_aes256_cbc,
        &ssh_aes128_gcm, &ssh_aes192_gcm, &ssh_aes256_gcm,
    };
    for (size_t i = 0; i < lenof(ciphers); i++)
        ssh_cipher_free(ssh_cipher_new(ciphers[i]));
    static const ssh_hashalg *const hashes[] = {
        &ssh_sha1, &ssh_sha256, &ssh_sha384, &ssh_sha512,
    };
    for (size_t i = 0; i < lenof(hashes); i++)
        ssh_hash_free(ssh_hash_new(hashes[i]));
}

int lc_key_convert(lc_key_read *read, const char *passphrase, const char *out,
                   const unsigned char salt[LC_KEY_SALT_LEN], char **error_out)
{
    Filename *out_file = filename_from_str(out);
    const char *error = NULL;
    int result = 2;
    ssh2_userkey *key = lc_key_import(read, passphrase, &error);
    /* The OpenSSH format's reader reports this as a plain error. */
    if (key == SSH2_WRONG_PASSPHRASE ||
        (!key && error && !strcmp(error, "decryption check failed"))) {
        result = 1;
    } else if (key) {
        ppk_save_parameters params = ppk_save_default_parameters;
        params.salt = salt;
        params.saltlen = LC_KEY_SALT_LEN;
        if (ppk_save_f(out_file, key, passphrase && *passphrase ? passphrase : NULL,
                       &params)) {
            result = 0;
        } else {
            error = "could not write the converted key";
        }
        ssh_key_free(key->key);
        sfree(key->comment);
        sfree(key);
    }
    if (result == 2 && error_out)
        *error_out = dupstr(error ? error : "this key could not be read");
    filename_free(out_file);
    return result;
}
