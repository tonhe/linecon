/*
 * When a server closes the connection, PuTTY marks the reader of that connection and has it look
 * again. That can miss the end in two ways, and the session would look connected for good:
 *
 * - The SSH-2 reader waits for the packets that came before the end to be dealt with, but nothing
 *   wakes it when they have been. It is woken here.
 * - A new reader takes over once the server's version line has been read. If the end was already
 *   there, only the old one knows. It is handed on here.
 *
 * forward_lookup.cmake renames the calls that make and free the readers, to know which there are,
 * jump hosts' included.
 */
#include <stdlib.h>

#include "putty.h"
#include "ssh.h"
#include "ssh/bpp.h"

#include "shim_internal.h"

typedef struct connection {
    BinaryPacketProtocol *bpp;
    size_t woken_at; /* how much input was left when it was last woken */
    struct connection *next;
} connection;

static connection *g_connections;

static BinaryPacketProtocol *listed(BinaryPacketProtocol *bpp)
{
    connection *c = snew(connection);
    c->bpp = bpp;
    c->woken_at = SIZE_MAX;
    c->next = g_connections;
    g_connections = c;
    return bpp;
}

BinaryPacketProtocol *linecon_bpp_new(LogContext *logctx, struct DataTransferStats *stats,
                                      bool is_server)
{
    return listed(ssh2_bpp_new(logctx, stats, is_server));
}

BinaryPacketProtocol *linecon_bpp1_new(LogContext *logctx)
{
    return listed(ssh1_bpp_new(logctx));
}

/* Also gets the ones that read the version, which are not listed. PuTTY frees such a one after
 * the reader that takes over is in place and due to run. */
void linecon_bpp_free(BinaryPacketProtocol *bpp)
{
    for (connection **at = &g_connections; *at; at = &(*at)->next) {
        connection *c = *at;
        if (c->bpp == bpp) {
            *at = c->next;
            sfree(c);
            break;
        }
    }
    if (bpp->input_eof)
        for (connection *c = g_connections; c; c = c->next)
            if (c->bpp->ssh == bpp->ssh)
                c->bpp->input_eof = true;
    ssh_bpp_free(bpp);
}

void lc_shim_wake_ended_connections(void)
{
    for (connection *c = g_connections; c; c = c->next) {
        BinaryPacketProtocol *bpp = c->bpp;
        if (!bpp->input_eof || pq_peek(&bpp->in_pq))
            continue;
        /* It may be waiting for new keys instead, and waking it does nothing then. Once it has
         * them it reads on, so once for each amount left is enough, and can't go round forever. */
        size_t left = bufchain_size(bpp->in_raw);
        if (left == c->woken_at)
            continue;
        c->woken_at = left;
        queue_idempotent_callback(&bpp->ic_in_raw);
    }
}
