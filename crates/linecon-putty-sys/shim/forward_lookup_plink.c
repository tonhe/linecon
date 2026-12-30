/* What forward_lookup.cmake renames, passed straight on. Only for the plink the build links. */
#include "putty.h"

SockAddr *linecon_pf_lookup(const char *host, int port, char **canonicalname, Conf *conf,
                            int addressfamily, LogContext *logctx, const char *reason)
{
    return name_lookup(host, port, canonicalname, conf, addressfamily, logctx, reason);
}

Socket *linecon_pf_connect(SockAddr *addr, const char *hostname, int port, bool privport,
                           bool oobinline, bool nodelay, bool keepalive, Plug *plug,
                           Conf *conf, Interactor *itr)
{
    return new_connection(addr, hostname, port, privport, oobinline, nodelay, keepalive, plug,
                          conf, itr);
}

SockAddr *linecon_lookup_hook(const char *host, char **canonicalname, int address_family)
{
    return sk_namelookup(host, canonicalname, address_family);
}

agent_pending_query *linecon_agent_login_query(
    strbuf *query, void **out, int *outlen,
    void (*callback)(void *, void *, int), void *callback_ctx)
{
    return agent_query(query, out, outlen, callback, callback_ctx);
}

agent_pending_query *linecon_agent_forward_query(
    strbuf *query, void **out, int *outlen,
    void (*callback)(void *, void *, int), void *callback_ctx)
{
    return agent_query(query, out, outlen, callback, callback_ctx);
}

void linecon_agent_cancel(agent_pending_query *q) { agent_cancel_query(q); }

#ifdef _WIN32
Socket *linecon_agent_connect(Plug *plug) { return agent_connect(plug); }
const char *linecon_win_error_text(int error) { return win_strerror(error); }
#endif
