/* What forward_lookup.cmake renames, passed straight on. Only for the plink the build links. */
#include "putty.h"
#include "ssh.h"
#include "ssh/bpp.h"
#include "ssh/ppl.h"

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

PacketProtocolLayer *linecon_userauth_new(
    PacketProtocolLayer *successor_layer, const char *hostname, int port,
    const char *fullhostname, Filename *keyfile, Filename *detached_cert, bool show_banner,
    bool tryagent, bool notrivialauth, const char *default_username, bool change_username,
    bool try_ki_auth, bool try_gssapi_auth, bool try_gssapi_kex_auth, bool gssapi_fwd,
    struct ssh_connection_shared_gss_state *shgss, const char *auth_plugin)
{
    return ssh2_userauth_new(successor_layer, hostname, port, fullhostname, keyfile,
                             detached_cert, show_banner, tryagent, notrivialauth,
                             default_username, change_username, try_ki_auth, try_gssapi_auth,
                             try_gssapi_kex_auth, gssapi_fwd, shgss, auth_plugin);
}

PacketProtocolLayer *linecon_login1_new(Conf *conf, const char *host, int port,
                                        PacketProtocolLayer *successor_layer)
{
    return ssh1_login_new(conf, host, port, successor_layer);
}

BinaryPacketProtocol *linecon_bpp_new(LogContext *logctx, struct DataTransferStats *stats,
                                      bool is_server)
{
    return ssh2_bpp_new(logctx, stats, is_server);
}

BinaryPacketProtocol *linecon_bpp1_new(LogContext *logctx) { return ssh1_bpp_new(logctx); }

void linecon_bpp_free(BinaryPacketProtocol *bpp) { ssh_bpp_free(bpp); }

int linecon_key_type(const Filename *name) { return key_type(name); }

bool linecon_ppk_loadpub(const Filename *name, char **algorithm, BinarySink *bs, char **comment,
                         const char **error)
{
    return ppk_loadpub_f(name, algorithm, bs, comment, error);
}

bool linecon_ppk_encrypted(const Filename *name, char **comment)
{
    return ppk_encrypted_f(name, comment);
}

ssh2_userkey *linecon_ppk_load(const Filename *name, const char *passphrase, const char **error)
{
    return ppk_load_f(name, passphrase, error);
}

int linecon_rsa1_loadpub(const Filename *name, BinarySink *bs, char **comment,
                         const char **error)
{
    return rsa1_loadpub_f(name, bs, comment, error);
}

bool linecon_rsa1_encrypted(const Filename *name, char **comment)
{
    return rsa1_encrypted_f(name, comment);
}

int linecon_rsa1_load(const Filename *name, RSAKey *key, const char *passphrase,
                      const char **error)
{
    return rsa1_load_f(name, key, passphrase, error);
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
