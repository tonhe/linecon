/*
 * C interface between PuTTY and the Rust engine crate.
 *
 * Threading: PuTTY keeps global state (timers, callbacks, socket tables), so
 * every function here runs on a single engine thread, the one inside
 * lc_engine_run(). The exception is lc_engine_wake(), callable from anywhere.
 */
#ifndef LINECON_SHIM_H
#define LINECON_SHIM_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct lc_session lc_session;

typedef enum {
    LC_EV_OUTPUT = 0,    /* data/len: bytes from the peer (arg: 1 if stderr) */
    LC_EV_STARTED,       /* authentication finished, session is live */
    LC_EV_ECHOEDIT,      /* arg: bit 0 echo, bit 1 line editing */
    LC_EV_PROMPT,        /* see lc_prompt_* accessors */
    LC_EV_HOSTKEY,       /* text: description, str1: key type, str2: key */
    LC_EV_WEAK_CRYPTO,   /* text: description of the weak primitive */
    LC_EV_LOG,           /* text: PuTTY event log line */
    LC_EV_FATAL,         /* text: connection failure reason */
    LC_EV_CLOSED,        /* arg: exit code or -1, text: reason or NULL */
    LC_EV_SENDOK,        /* backend is ready to accept input */
    LC_EV_SENT,          /* arg: bytes still buffered towards the peer */
} lc_event_kind;

typedef struct {
    lc_event_kind kind;
    void *user;
    const uint8_t *data;
    size_t len;
    int arg;
    const char *text;
    const char *str1;
    const char *str2;
    /* LC_EV_HOSTKEY: the host this key is for. */
    const char *host;
    /* LC_EV_PROMPT: n_prompts entries in prompt_text/prompt_echo. */
    size_t n_prompts;
    const char *const *prompt_text;
    const unsigned char *prompt_echo;
    /* LC_EV_HOSTKEY: which question this is, for the answer to name. */
    int question;
    /* LC_EV_CLOSED, SSH only: the connection was lost, and nobody ended it. */
    int dropped;
} lc_event;

/* What PuTTY's event log has said about an SSH connection. */
typedef struct {
    bool login_open;       /* a login was tried, and not accepted yet */
    bool exit_status_seen; /* the remote command is known to have ended */
    bool jump_login_done;
} lc_ssh_progress;

void lc_follow_ssh_log(lc_ssh_progress *progress, const char *line);

/* A key file or certificate, read into memory. Reading can take for ever, so it never happens
 * on the engine thread. */
typedef struct lc_key_read lc_key_read;
/* Any thread. */
lc_key_read *lc_key_read_new(const char *path);
/* Any thread. Blocks for as long as the file does. Call it once. */
void lc_key_read_run(lc_key_read *read);
/* Any thread. Wipes what was read. */
void lc_key_read_free(lc_key_read *read);
/* Engine thread only. Takes the read, whether or not anything still waits for it. */
void lc_key_read_done(uint64_t id, lc_key_read *read);
/* For tests. Any thread: how many reads are not wiped and freed yet. */
int lc_key_reads_held(void);
/* For tests. Engine thread only: how long a login waits for its files, in ms. 0 for the usual. */
void lc_key_read_limit(int limit);

/* OpenSSH private keys, which PuTTY only reads once converted. */
/* Engine thread only. */
int lc_key_openssh_status(lc_key_read *read); /* 0 other, 1 plain, 2 encrypted */
#define LC_KEY_SALT_LEN 16
/* Engine thread only. Draws the salt and builds the shared tables a conversion reads. */
void lc_key_convert_prepare(unsigned char salt[LC_KEY_SALT_LEN]);
/* Any thread, once lc_key_convert_prepare has returned and its salt was handed over.
 * 0 done, 1 wrong passphrase, 2 failed with *error_out set (free with lc_string_free). */
int lc_key_convert(lc_key_read *read, const char *passphrase, const char *out,
                   const unsigned char salt[LC_KEY_SALT_LEN], char **error_out);

/* Host key store. check returns 0 match, 1 unknown, 2 changed. */
typedef struct {
    size_t (*on_event)(const lc_event *ev); /* LC_EV_OUTPUT: returns backlog */
    void (*on_drain)(void *ctx);            /* run queued engine commands */
    int (*hostkey_check)(void *ctx, const char *host, int port,
                         const char *keytype, const char *key);
    void (*hostkey_store)(void *ctx, const char *host, int port,
                          const char *keytype, const char *key);
    /* Look a host name up without holding up the engine thread: call lc_lookup_run on another
     * thread, then lc_lookup_done on this one. Returns 0 if there is no room for it. */
    int (*lookup_start)(void *ctx, uint64_t id, const char *host, int family);
    /* The answer is no longer wanted. It may still be delivered. */
    void (*lookup_cancel)(void *ctx, uint64_t id);
    /* Takes `read`: call lc_key_read_run on another thread, then lc_key_read_done on this one,
     * or lc_key_read_free once it has been cancelled. */
    void (*key_read_start)(void *ctx, uint64_t id, const char *path, lc_key_read *read);
    /* The file is no longer wanted. It may still be delivered. */
    void (*key_read_cancel)(void *ctx, uint64_t id);
    void *ctx;
} lc_callbacks;

typedef struct lc_lookup lc_lookup;
/* Any thread. Blocks for as long as the system's resolver does. */
lc_lookup *lc_lookup_run(const char *host, int family);
/* Engine thread only. Takes the lookup, whether or not anything still waits for it. */
void lc_lookup_done(uint64_t id, lc_lookup *lookup);

typedef struct {
    const char *key;
    const char *value;
} lc_setting;

int lc_engine_init(const lc_callbacks *cb);
void lc_engine_run(void);  /* returns after lc_engine_stop() */
void lc_engine_stop(void);
void lc_engine_wake(void); /* thread-safe */
/* Whether PuTTY's random pool is set up. */
int lc_random_pool_live(void);
/* For tests: how long, in milliseconds, the SSH agent may take to accept a request, to list its
 * keys and to do anything else. 0 is the usual limit. On the engine thread. */
void lc_agent_limits(int send, int list, int answer);

/* Settings use PuTTY's saved-session vocabulary (HostName, Protocol, ...). */
lc_session *lc_session_open(const lc_setting *settings, size_t n, void *user,
                            char **error_out);
void lc_session_send(lc_session *s, const void *data, size_t len);
void lc_session_size(lc_session *s, int cols, int rows);
int lc_session_special(lc_session *s, int code, int arg);
void lc_session_unthrottle(lc_session *s, size_t backlog);
void lc_session_answer_prompt(lc_session *s, const char *const *answers,
                              size_t n);
void lc_session_cancel_prompt(lc_session *s);
/* What became of looking up the key LC_EV_HOSTKEY told of. The connection goes on if the key is
 * known. Returns 1 when the user has to be asked, and 0 when it is known or the question is no
 * longer open. */
int lc_session_hostkey_checked(lc_session *s, int question, int known);
/* verdict: 0 reject, 1 accept once, 2 accept once the key is saved. An answer to any
 * question but the one now open does nothing. Returns 1 when the caller has to save the key
 * and then call lc_session_hostkey_saved. */
int lc_session_answer_hostkey(lc_session *s, int question, int verdict);
void lc_session_hostkey_saved(lc_session *s, int question);
void lc_session_answer_weak(lc_session *s, int accept);
void lc_session_close(lc_session *s);

/* Special codes, mapped onto PuTTY's SessionSpecialCode. */
enum { LC_SPECIAL_BREAK = 1, LC_SPECIAL_EOF, LC_SPECIAL_PING, LC_SPECIAL_REKEY };

void lc_free_string(char *s);

#ifdef __cplusplus
}
#endif
#endif
