/* The Unix half of agent_query.c: a socket that never blocks. */
#ifndef _WIN32
#include <errno.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>

#include "agent_query.h"
#include "pageant.h"

/* How often to try again while the agent's queue is full. Nothing says when it has room. */
#define RETRY (TICKSPERSEC / 20)

struct lc_agent_io {
    int fd;
    struct sockaddr_un addr;
    unsigned long retry;
    size_t sent;
    unsigned char length[4];
    char *reply;           /* once its length is known */
    size_t got, size;
};

static bool has_fd(agent_pending_query *q, const void *fd)
{
    return q->io && q->io->fd == *(const int *)fd;
}

static bool would_block(void)
{
    return errno == EAGAIN || errno == EWOULDBLOCK || errno == EINTR;
}

/* These two do what they can now. They return false if the agent has gone. */
static bool send_some(agent_pending_query *q)
{
    struct lc_agent_io *io = q->io;
    while (io->sent < q->request->len) {
        ssize_t n = write(io->fd, q->request->u + io->sent, q->request->len - io->sent);
        if (n < 0 && would_block())
            return true;
        if (n <= 0)
            return false;
        io->sent += n;
    }
    return true;
}

static bool receive_some(struct lc_agent_io *io)
{
    while (!io->reply || io->got < io->size) {
        ssize_t n = io->reply
            ? read(io->fd, io->reply + io->got, io->size - io->got)
            : read(io->fd, io->length + io->got, 4 - io->got);
        if (n < 0 && would_block())
            return true;
        if (n <= 0)
            return false;
        io->got += n;
        if (!io->reply && io->got == 4) {
            size_t len = GET_32BIT_MSB_FIRST(io->length);
            if (len > AGENT_MAX_MSGLEN)
                return false;
            io->size = len + 4;
            io->reply = snewn(io->size, char);
            memcpy(io->reply, io->length, 4);
        }
    }
    return true;
}

static void ready(int fd, int event);

static bool start_sending(agent_pending_query *q)
{
    struct lc_agent_io *io = q->io;
    if (!send_some(q))
        return false;
    if (io->sent < q->request->len) {
        uxsel_set(io->fd, SELECT_W, ready);
    } else {
        uxsel_set(io->fd, SELECT_R, ready);
        lc_agent_sent(q);
    }
    return true;
}

static void ready(int fd, int event)
{
    agent_pending_query *q = lc_agent_find(has_fd, &fd);
    if (!q) {
        uxsel_del(fd);
        return;
    }
    struct lc_agent_io *io = q->io;
    if (event == SELECT_W) {
        if (io->sent < q->request->len && !start_sending(q))
            lc_agent_done(q, NULL, 0);
    } else if (!receive_some(io)) {
        lc_agent_done(q, NULL, 0);
    } else if (io->reply && io->got == io->size) {
        char *reply = io->reply;
        io->reply = NULL;
        lc_agent_done(q, reply, (int)io->size);
    }
}

static void try_again(void *ctx, unsigned long now);

/* Connects, or arranges to try again. */
static bool try_connect(agent_pending_query *q)
{
    struct lc_agent_io *io = q->io;
    if (connect(io->fd, (struct sockaddr *)&io->addr, sizeof(io->addr)) == 0)
        return start_sending(q);
    if (!would_block())
        return false;
    io->retry = schedule_timer(RETRY, try_again, q);
    return true;
}

static void try_again(void *ctx, unsigned long now)
{
    if (!lc_agent_waiting(ctx))
        return;
    agent_pending_query *q = (agent_pending_query *)ctx;
    /* As in out_of_time, this may be left from an earlier query. */
    if (now != q->io->retry)
        return;
    if (!try_connect(q))
        lc_agent_done(q, NULL, 0);
    /* As in out_of_time. The main loop has also listed what to wait for already. */
    lc_engine_wake();
}

bool lc_agent_io_start(agent_pending_query *q)
{
    const char *path = getenv("SSH_AUTH_SOCK");
    struct lc_agent_io *io = snew(struct lc_agent_io);
    memset(io, 0, sizeof(*io));
    q->io = io;
    io->fd = -1;
    if (!path || strlen(path) >= sizeof(io->addr.sun_path))
        return false;
    io->addr.sun_family = AF_UNIX;
    strcpy(io->addr.sun_path, path);
    io->fd = socket(PF_UNIX, SOCK_STREAM, 0);
    if (io->fd < 0)
        return false;
    cloexec(io->fd);
    nonblock(io->fd);
    return try_connect(q);
}

void lc_agent_io_stop(agent_pending_query *q)
{
    struct lc_agent_io *io = q->io;
    if (!io)
        return;
    if (io->fd >= 0) {
        uxsel_del(io->fd);
        close(io->fd);
    }
    sfree(io->reply);
    sfree(io);
    q->io = NULL;
}
#endif
