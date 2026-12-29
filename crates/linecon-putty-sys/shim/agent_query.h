#ifndef LINECON_AGENT_QUERY_H
#define LINECON_AGENT_QUERY_H

#include "shim_internal.h"

/* PuTTY only passes a pointer to this around, so it need not be the one in its own
 * agent-client.c. */
struct agent_pending_query {
    agent_pending_query *next;
    strbuf *request;       /* with its length in front, ready to send */
    bool forwarded;
    unsigned long deadline;
    void (*callback)(void *, void *, int);
    void *callback_ctx;
    struct lc_agent_io *io;
};

/* What each platform does. Starting fails if there is no agent. Stopping lets go of
 * everything, whatever state it is in. None of these may wait. */
bool lc_agent_io_start(agent_pending_query *q);
void lc_agent_io_stop(agent_pending_query *q);

/* What the platform reports. The agent now has the whole request: */
void lc_agent_sent(agent_pending_query *q);
/* It answered, and `reply` is snewn'd, or it failed and that is NULL. Frees the query. */
void lc_agent_done(agent_pending_query *q, void *reply, int len);

/* Whether a timer's context is still a query. Cancelling a timer leaves it queued, and it fires
 * if anything else has a timer at the same address by then, so ask this before using it. */
bool lc_agent_waiting(const void *ctx);

/* The oldest query that `test` accepts. */
agent_pending_query *lc_agent_find(bool (*test)(agent_pending_query *q, const void *what),
                                   const void *what);

#ifdef _WIN32
/* For a thread of the shim's own: PuTTY's error texts live in a table with no lock, so from
 * here on this thread gets a fixed one. See forward_lookup.c. */
void lc_win_errors_quiet(void);
#endif

#endif
