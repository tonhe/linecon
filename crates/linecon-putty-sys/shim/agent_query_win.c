/* The Windows half of agent_query.c. Pageant is asked over a named pipe, or by a window message
 * if it has no pipe. Sending the message waits until Pageant has answered, and nothing can cut
 * that short, so each request has a thread of its own. The engine thread only collects results. */
#ifdef _WIN32
#include "agent_query.h"
#include "pageant.h"
#include "security-api.h"

/* A thread stuck on a hung Pageant stays until Pageant moves or linecon quits, so there is an
 * end to those too. Requests over this wait for a thread, until their time is up. */
#define MAX_THREADS 16

struct lc_agent_io {
    /* Only the engine thread uses these. */
    agent_pending_query *q;    /* NULL once nobody wants the answer */
    bool started;
    /* Set before the thread starts. */
    strbuf *request;
    char *pipe;
    HANDLE stop;
    /* Set by the thread before it hands this back through `finished`. */
    void *reply;
    int len;
    struct lc_agent_io *next;
};

static int threads;
static CRITICAL_SECTION lock;
static struct lc_agent_io *finished;
static HANDLE finished_event;

/* One read or write on the pipe, given up if the query is. */
static bool transfer(struct lc_agent_io *io, HANDLE pipe, HANDLE event, bool writing,
                     void *data, DWORD len, DWORD *done)
{
    OVERLAPPED ovl;
    memset(&ovl, 0, sizeof(ovl));
    ovl.hEvent = event;
    bool now = writing ? WriteFile(pipe, data, len, NULL, &ovl)
                       : ReadFile(pipe, data, len, NULL, &ovl);
    if (!now) {
        if (GetLastError() != ERROR_IO_PENDING)
            return false;
        HANDLE either[2] = { event, io->stop };
        if (WaitForMultipleObjects(2, either, false, INFINITE) != WAIT_OBJECT_0)
            CancelIoEx(pipe, &ovl);
    }
    /* After a cancel this still waits until Windows has let go of `data`. */
    return GetOverlappedResult(pipe, &ovl, done, true) && *done > 0;
}

static bool transfer_all(struct lc_agent_io *io, HANDLE pipe, HANDLE event, bool writing,
                         void *data, size_t len)
{
    for (size_t at = 0; at < len;) {
        DWORD done;
        if (!transfer(io, pipe, event, writing, (char *)data + at, (DWORD)(len - at), &done))
            return false;
        at += done;
    }
    return true;
}

/* False if the request never got to an agent through the pipe. */
static bool ask_pipe(struct lc_agent_io *io)
{
    char *err = NULL;
    HANDLE pipe = connect_to_named_pipe(io->pipe, &err);
    if (pipe == INVALID_HANDLE_VALUE) {
        sfree(err);
        return false;
    }
    HANDLE event = CreateEvent(NULL, true, false, NULL);
    bool sent = event &&
        transfer_all(io, pipe, event, true, io->request->u, io->request->len);
    unsigned char length[4];
    if (sent && transfer_all(io, pipe, event, false, length, 4)) {
        size_t len = GET_32BIT_MSB_FIRST(length);
        if (len <= AGENT_MAX_MSGLEN) {
            char *reply = snewn(len + 4, char);
            memcpy(reply, length, 4);
            if (transfer_all(io, pipe, event, false, reply + 4, len)) {
                io->reply = reply;
                io->len = (int)len + 4;
            } else {
                sfree(reply);
            }
        }
    }
    if (event)
        CloseHandle(event);
    CloseHandle(pipe);
    return sent;
}

static DWORD WINAPI ask(void *ctx)
{
    struct lc_agent_io *io = (struct lc_agent_io *)ctx;
    lc_win_errors_quiet();
    /* With no callback, PuTTY's own function waits for the answer, which is fine here. It is
     * what sends the window message. */
    if (!ask_pipe(io) && WaitForSingleObject(io->stop, 0) != WAIT_OBJECT_0)
        agent_query(io->request, &io->reply, &io->len, NULL, NULL);
    EnterCriticalSection(&lock);
    io->next = finished;
    finished = io;
    LeaveCriticalSection(&lock);
    SetEvent(finished_event);
    return 0;
}

static void io_free(struct lc_agent_io *io)
{
    strbuf_free(io->request);
    sfree(io->pipe);
    sfree(io->reply);
    if (io->stop)
        CloseHandle(io->stop);
    sfree(io);
}

static bool start_thread(struct lc_agent_io *io)
{
    HANDLE thread = CreateThread(NULL, 0, ask, io, 0, NULL);
    if (!thread)
        return false;
    CloseHandle(thread);
    io->started = true;
    threads++;
    lc_agent_sent(io->q);
    return true;
}

static bool not_started(agent_pending_query *q, const void *unused)
{
    return !q->io->started;
}

static void collect(void *unused)
{
    EnterCriticalSection(&lock);
    struct lc_agent_io *io = finished;
    finished = NULL;
    LeaveCriticalSection(&lock);
    while (io) {
        struct lc_agent_io *next = io->next;
        agent_pending_query *q = io->q;
        void *reply = io->reply;
        int len = io->len;
        threads--;
        if (q) {
            io->reply = NULL;
            q->io = NULL;
        }
        io_free(io);
        if (q)
            lc_agent_done(q, reply, len);
        io = next;
    }
    agent_pending_query *q;
    while (threads < MAX_THREADS && (q = lc_agent_find(not_started, NULL)) != NULL) {
        if (!start_thread(q->io))
            lc_agent_done(q, NULL, 0);
    }
}

bool lc_agent_io_start(agent_pending_query *q)
{
    if (!finished_event) {
        /* PuTTY sets these up on first use, with no lock. */
        got_advapi();
        get_user_sid();
        InitializeCriticalSection(&lock);
        finished_event = CreateEvent(NULL, false, false, NULL);
        add_handle_wait(finished_event, collect, NULL);
    }
    struct lc_agent_io *io = snew(struct lc_agent_io);
    memset(io, 0, sizeof(*io));
    io->q = q;
    io->request = strbuf_dup_nm(ptrlen_from_strbuf(q->request));
    io->pipe = agent_named_pipe_name();
    io->stop = CreateEvent(NULL, true, false, NULL);
    q->io = io;
    if (!io->stop)
        return false;
    return threads >= MAX_THREADS || start_thread(io);
}

/* For a forwarded agent, PuTTY first tries to join the channel straight to Pageant's pipe, and
 * waits on the engine thread for as long as the pipe is busy. Failing here makes it send each
 * request through linecon_agent_forward_query instead. The Unix version never waits, and keeps
 * its direct connection, which agents that tie a key to a connection need. */
Socket *linecon_agent_connect(Plug *plug)
{
    return new_error_socket_consume_string(plug, dupstr("asked one request at a time"));
}

void lc_agent_io_stop(agent_pending_query *q)
{
    struct lc_agent_io *io = q->io;
    q->io = NULL;
    if (!io)
        return;
    if (io->started) {
        io->q = NULL;
        SetEvent(io->stop);    /* and collect() frees it */
    } else {
        io_free(io);
    }
}
#endif
