#ifndef LINECON_SHIM_INTERNAL_H
#define LINECON_SHIM_INTERNAL_H

#include "linecon_shim.h"
#include "putty.h"
#include "storage.h"

settings_r *lc_settings_from_kv(const lc_setting *settings, size_t n);
void lc_settings_free(settings_r *sr);
void lc_set_jump_session(const char *name, settings_r *sr);

int lc_shim_hostkey_check(const char *host, int port, const char *keytype,
                          const char *key);
void lc_shim_hostkey_store(const char *host, int port, const char *keytype,
                           const char *key);
bool lc_shim_lookup_start(uint64_t id, const char *host, int family);
void lc_shim_lookup_cancel(uint64_t id);
void lc_shim_key_read_start(uint64_t id, const char *path, lc_key_read *read);
void lc_shim_key_read_cancel(uint64_t id);
void lc_shim_wake_ended_connections(void);

/* Any thread, once lc_key_convert_prepare has returned. The read must not be in use elsewhere.
 * NULL with *error set, or SSH2_WRONG_PASSPHRASE. */
struct ssh2_userkey *lc_key_import(lc_key_read *read, const char *passphrase,
                                   const char **error);

#endif
