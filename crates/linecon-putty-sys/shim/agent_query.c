/* Asking the SSH agent without holding up the engine thread, which every session shares.
 *
 * PuTTY's own agent_query waits for the agent to take the connection and the request, and only
 * then goes on with other work. An agent that is busy or stuck would stop every session.
 * forward_lookup.cmake points PuTTY's callers here instead. Everything below runs on the
 * engine thread, and the platform's part never waits.
 *
 * An agent that does not answer in time counts as one that failed. A login then tries its next
 * method, and a server using a forwarded agent is told that the request failed. */
#include "agent_query.h"
#include "pageant.h"
#include "ssh.h"

/* A key list may need the person to unlock the agent, and a signature may need them to find
 * and touch a security key. */
enum { SEND_LIMIT = 20 * TICKSPERSEC, LIST_LIMIT = 60 * TICKSPERSEC,
       ANSWER_LIMIT = 120 * TICKSPERSEC };
static int send_limit = SEND_LIMIT, list_limit = LIST_LIMIT, answer_limit = ANSWER_LIMIT;

/* A server can ask as often as it likes, so there is an end to how many wait at once. */
#define MAX_FORWARDED 32

/* Oldest first. */
static agent_pending_query *queries;

void lc_agent_limits(int send, int list, int answer)
{
    send_limit = send > 0 ? send : SEND_LIMIT;
    list_limit = list > 0 ? list : LIST_LIMIT;
    answer_limit = answer > 0 ? answer : ANSWER_LIMIT;
}

agent_pending_query *lc_agent_find(bool (*test)(agent_pending_query *q, const void *what),
                                   const void *what)
{
    agent_pending_query *q = queries;
    while (q && !test(q, what))
        q = q->next;
    return q;
}

bool lc_agent_waiting(const void *ctx)
{
    const agent_pending_query *q = queries;
    while (q && q != ctx)
        q = q->next;
    return q != NULL;
}

static void query_free(agent_pending_query *q)
{
    agent_pending_query **p = &queries;
    while (*p != q)
        p = &(*p)->next;
    *p = q->next;
    lc_agent_io_stop(q);
    expire_timer_context(q);
    strbuf_free(q->request);
    sfree(q);
}

void lc_agent_done(agent_pending_query *q, void *reply, int len)
{
    void (*callback)(void *, void *, int) = q->callback;
    void *ctx = q->callback_ctx;
    /* The callback may ask the next thing straight away. */
    query_free(q);
    callback(ctx, reply, reply ? len : 0);
}

static void out_of_time(void *ctx, unsigned long now)
{
    if (!lc_agent_waiting(ctx))
        return;
    agent_pending_query *q = (agent_pending_query *)ctx;
    /* An earlier deadline, or one of an earlier query at the same address, still comes by. */
    if (now == q->deadline) {
        lc_agent_done(q, NULL, 0);
        /* PuTTY's main loop decides how long to sleep before it runs the timers, so it would
         * not see what the callback left for it to do. */
        lc_engine_wake();
    }
}

void lc_agent_sent(agent_pending_query *q)
{
    unsigned char type = q->request->u[4];
    bool list = type == SSH1_AGENTC_REQUEST_RSA_IDENTITIES ||
        type == SSH2_AGENTC_REQUEST_IDENTITIES;
    q->deadline = schedule_timer(list ? list_limit : answer_limit, out_of_time, q);
}

static agent_pending_query *query_start(
    strbuf *query, bool forwarded, void **out, int *outlen,
    void (*callback)(void *, void *, int), void *callback_ctx)
{
    *out = NULL;
    *outlen = 0;
    /* Four bytes are kept for the length. A request with nothing after them means nothing. */
    if (query->len < 5)
        return NULL;
    if (forwarded) {
        int waiting = 0;
        for (agent_pending_query *q = queries; q; q = q->next)
            waiting += q->forwarded;
        if (waiting >= MAX_FORWARDED)
            return NULL;
    }

    agent_pending_query *q = snew(agent_pending_query);
    memset(q, 0, sizeof(*q));
    /* The caller frees its own. A request to add a key holds the key, so this is wiped. */
    q->request = strbuf_new_nm();
    put_data(q->request, query->u, query->len);
    strbuf_finalise_agent_query(q->request);
    q->forwarded = forwarded;
    q->callback = callback;
    q->callback_ctx = callback_ctx;
    agent_pending_query **end = &queries;
    while (*end)
        end = &(*end)->next;
    *end = q;
    q->deadline = schedule_timer(send_limit, out_of_time, q);
    if (!lc_agent_io_start(q)) {
        query_free(q);
        return NULL;
    }
    return q;
}

agent_pending_query *linecon_agent_login_query(
    strbuf *query, void **out, int *outlen,
    void (*callback)(void *, void *, int), void *callback_ctx)
{
    return query_start(query, false, out, outlen, callback, callback_ctx);
}

agent_pending_query *linecon_agent_forward_query(
    strbuf *query, void **out, int *outlen,
    void (*callback)(void *, void *, int), void *callback_ctx)
{
    return query_start(query, true, out, outlen, callback, callback_ctx);
}

void linecon_agent_cancel(agent_pending_query *q)
{
    query_free(q);
}
