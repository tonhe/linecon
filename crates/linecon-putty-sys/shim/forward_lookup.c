/*
 * Host name lookups for remote port forwards.
 *
 * PuTTY looks a forward's destination up and connects to it in one go, on the thread that runs
 * every session. forward_lookup.cmake points those calls here instead. The lookup is handed to
 * the host program, which runs lc_lookup_run on a thread of its own, and the forward gets a
 * socket that keeps what is written to it until lc_lookup_done brings the answer.
 *
 * Everything here belongs to the engine thread, apart from lc_lookup_run.
 */
#include "shim_internal.h"

#ifdef _WIN32
#include <ws2tcpip.h>
#else
#include <arpa/inet.h>
#endif

struct lc_lookup {
    SockAddr *addr;
    char *canonical;
#ifdef _WIN32
    int error; /* a code whose text the engine thread has to fetch, or 0 */
#endif
};

typedef struct ForwardSocket ForwardSocket;
struct ForwardSocket {
    uint64_t id;         /* 0 once the lookup is over */
    ForwardSocket *next; /* in `waiting`, while id is set */
    Socket *inner;       /* the real connection, once there is one */
    Plug *plug;
    Conf *conf;
    int port;
    bool privport, oobinline, nodelay, keepalive;
    bufchain pending;
    bool eof, frozen, failed;
    bool busy, closed; /* closed while busy: freed at the end of lc_lookup_done */
    Socket sock;
};

static ForwardSocket *waiting;
static uint64_t last_id;

/* Set while PuTTY decides how to look a forward's destination up. */
static bool deciding;
/* The address standing in for a lookup that has yet to be made. */
static SockAddr *stand_in;
static int stand_in_family;

/* Whether this is an address already, which takes no lookup. */
static bool is_address(const char *host)
{
    unsigned char buf[sizeof(struct in6_addr)];
    char *bare = host_strduptrim(host);
    bool yes;
    bare[strcspn(bare, "%")] = '\0';
    yes = inet_pton(AF_INET, bare, buf) == 1 || inet_pton(AF_INET6, bare, buf) == 1;
    sfree(bare);
    return yes;
}

/* sk_namelookup as name_lookup calls it, once it has settled that no proxy will do it. */
SockAddr *linecon_lookup_hook(const char *host, char **canonicalname, int address_family)
{
    /* A leading slash is a Unix socket. */
    if (!deciding || host[0] == '/' || is_address(host))
        return sk_namelookup(host, canonicalname, address_family);
    *canonicalname = dupstr(host);
    stand_in = sk_nonamelookup(host);
    stand_in_family = address_family;
    return stand_in;
}

/* name_lookup as portfwdmgr_connect calls it. */
SockAddr *linecon_pf_lookup(const char *host, int port, char **canonicalname, Conf *conf,
                            int addressfamily, LogContext *logctx, const char *reason)
{
    SockAddr *addr;
    stand_in = NULL;
    deciding = true;
    addr = name_lookup(host, port, canonicalname, conf, addressfamily, logctx, reason);
    deciding = false;
    return addr;
}

static void stop_waiting(ForwardSocket *s)
{
    ForwardSocket **p = &waiting;
    while (*p != s)
        p = &(*p)->next;
    *p = s->next;
    s->id = 0;
}

static void free_socket(ForwardSocket *s)
{
    bufchain_clear(&s->pending);
    conf_free(s->conf);
    sfree(s);
}

static Plug *forward_plug(Socket *sock, Plug *p)
{
    ForwardSocket *s = container_of(sock, ForwardSocket, sock);
    Plug *old = s->plug;
    if (p) {
        s->plug = p;
        if (s->inner)
            sk_plug(s->inner, p);
    }
    return old;
}

static void forward_close(Socket *sock)
{
    ForwardSocket *s = container_of(sock, ForwardSocket, sock);
    if (s->id) {
        uint64_t id = s->id;
        stop_waiting(s);
        lc_shim_lookup_cancel(id);
    }
    if (s->inner) {
        sk_close(s->inner);
        s->inner = NULL;
    }
    if (s->busy)
        s->closed = true;
    else
        free_socket(s);
}

static size_t forward_write(Socket *sock, const void *data, size_t len)
{
    ForwardSocket *s = container_of(sock, ForwardSocket, sock);
    if (s->inner)
        return sk_write(s->inner, data, len);
    if (s->failed)
        return 0;
    if (len)
        bufchain_add(&s->pending, data, len);
    return bufchain_size(&s->pending);
}

static size_t forward_write_oob(Socket *sock, const void *data, size_t len)
{
    ForwardSocket *s = container_of(sock, ForwardSocket, sock);
    if (s->inner)
        return sk_write_oob(s->inner, data, len);
    return forward_write(sock, data, len); /* a forward never sends any */
}

static void forward_write_eof(Socket *sock)
{
    ForwardSocket *s = container_of(sock, ForwardSocket, sock);
    if (s->inner)
        sk_write_eof(s->inner);
    else
        s->eof = true;
}

static void forward_set_frozen(Socket *sock, bool frozen)
{
    ForwardSocket *s = container_of(sock, ForwardSocket, sock);
    s->frozen = frozen;
    if (s->inner)
        sk_set_frozen(s->inner, frozen);
}

static const char *forward_socket_error(Socket *sock)
{
    ForwardSocket *s = container_of(sock, ForwardSocket, sock);
    return s->inner ? sk_socket_error(s->inner) : NULL;
}

static SocketEndpointInfo *forward_endpoint_info(Socket *sock, bool peer)
{
    ForwardSocket *s = container_of(sock, ForwardSocket, sock);
    return s->inner ? sk_endpoint_info(s->inner, peer) : NULL;
}

static const SocketVtable forward_vt = {
    .plug = forward_plug,
    .close = forward_close,
    .write = forward_write,
    .write_oob = forward_write_oob,
    .write_eof = forward_write_eof,
    .set_frozen = forward_set_frozen,
    .socket_error = forward_socket_error,
    .endpoint_info = forward_endpoint_info,
};

/* new_connection as portfwdmgr_connect calls it. */
Socket *linecon_pf_connect(SockAddr *addr, const char *hostname, int port, bool privport,
                           bool oobinline, bool nodelay, bool keepalive, Plug *plug,
                           Conf *conf, Interactor *itr)
{
    ForwardSocket *s;
    uint64_t id;

    if (!stand_in || addr != stand_in)
        return new_connection(addr, hostname, port, privport, oobinline, nodelay, keepalive,
                              plug, conf, itr);
    assert(!itr); /* a forward has nobody to ask */
    stand_in = NULL;
    sk_addr_free(addr);

    id = ++last_id;
    if (!lc_shim_lookup_start(id, hostname, stand_in_family))
        return new_error_socket_fmt(plug, "Too many host names are being looked up at once");

    s = snew(ForwardSocket);
    memset(s, 0, sizeof(*s));
    s->sock.vt = &forward_vt;
    s->id = id;
    s->plug = plug;
    s->conf = conf_copy(conf);
    s->port = port;
    s->privport = privport;
    s->oobinline = oobinline;
    s->nodelay = nodelay;
    s->keepalive = keepalive;
    bufchain_init(&s->pending);
    s->next = waiting;
    waiting = s;
    return &s->sock;
}

#ifdef _WIN32
/* win_strerror keeps the texts it has fetched in a table with no lock, so a lookup's own
 * thread only notes the code. A thread that asks the agent does the same. */
static THREADLOCAL bool on_lookup_thread;
static THREADLOCAL int lookup_error;

const char *linecon_win_error_text(int error)
{
    if (!on_lookup_thread)
        return win_strerror(error);
    lookup_error = error;
    return "Host lookup failed";
}

void lc_win_errors_quiet(void) { on_lookup_thread = true; }
#endif

lc_lookup *lc_lookup_run(const char *host, int family)
{
    lc_lookup *l = snew(lc_lookup);
    l->canonical = NULL;
#ifdef _WIN32
    on_lookup_thread = true;
    lookup_error = 0;
#endif
    l->addr = sk_namelookup(host, &l->canonical, family);
#ifdef _WIN32
    l->error = lookup_error;
    on_lookup_thread = false;
#endif
    return l;
}

static const char *lookup_failure(lc_lookup *l)
{
#ifdef _WIN32
    if (l->error)
        return win_strerror(l->error);
#endif
    return sk_addr_error(l->addr);
}

static void fail(ForwardSocket *s, const char *error)
{
    char *text = dupstr(error);
    if (s->inner) {
        sk_close(s->inner);
        s->inner = NULL;
    }
    s->failed = true;
    plug_closing_error(s->plug, text);
    sfree(text);
}

/* Connects, and hands over what happened in the meantime. The plug can close `s` in any of
 * these calls. */
static void connect_now(ForwardSocket *s, lc_lookup *l)
{
    const char *error;
    size_t backlog = 0;
    bool wrote = false;
    SockAddr *addr = l->addr;
    Socket *inner;

    l->addr = NULL; /* new_connection frees it */
    inner = new_connection(addr, l->canonical, s->port, s->privport, s->oobinline, s->nodelay,
                           s->keepalive, s->plug, s->conf, NULL);
    if (s->closed) {
        sk_close(inner);
        return;
    }
    s->inner = inner;
    if ((error = sk_socket_error(inner)) != NULL) {
        fail(s, error);
        return;
    }
    if (s->frozen)
        sk_set_frozen(s->inner, true);
    while (!s->closed && bufchain_size(&s->pending) > 0) {
        ptrlen data = bufchain_prefix(&s->pending);
        backlog = sk_write(s->inner, data.ptr, data.len);
        bufchain_consume(&s->pending, data.len);
        wrote = true;
    }
    if (!s->closed && s->eof)
        sk_write_eof(s->inner);
    if (!s->closed && wrote)
        plug_sent(s->plug, backlog);
}

void lc_lookup_done(uint64_t id, lc_lookup *l)
{
    ForwardSocket *s = waiting;
    while (s && s->id != id)
        s = s->next;
    if (s) {
        const char *error = lookup_failure(l);
        stop_waiting(s);
        s->busy = true;
        if (error)
            fail(s, error);
        else
            connect_now(s, l);
        s->busy = false;
        if (s->closed)
            free_socket(s);
    }
    if (l->addr)
        sk_addr_free(l->addr);
    sfree(l->canonical);
    sfree(l);
}
