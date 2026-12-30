// Source-level interop for the matching Gale compiler, not a versioned binary ABI.
// C borrows arguments for the duration of the call. Return a new owned string
// (or retain an existing one). Do not store borrowed pointers or mutate arrays.
#ifndef GALE_RUNTIME_H
#define GALE_RUNTIME_H
#include <stdbool.h>
#include <stdint.h>

typedef void (*elem_fn)(void *);

typedef struct {
    int64_t rc;
    int64_t len;
    char bytes[];
} Str;

typedef struct {
    int64_t rc;
    int64_t len;
    int64_t cap;
    int64_t elem_size;
    elem_fn copy;
    elem_fn drop;
    char data[];
} Arr;

typedef struct {
    char *buf;
    int64_t len, cap;
} Builder;

void gale_panic(const char *msg, const char *loc) __attribute__((noreturn));
void gale_retain(void *p);
Str *gale_str_new(const char *bytes, int64_t len);
void gale_str_release(Str *s);
Builder *gale_sb_new(void);
void gale_sb_bytes(Builder *b, const char *p, int64_t n);
void gale_sb_cstr(Builder *b, const char *s);
void gale_sb_str(Builder *b, Str *s);
Str *gale_sb_finish(Builder *b);
bool gale_read_line(Str **out);
int64_t gale_term_interactive(void);
void gale_term_write(Str *text, int64_t diagnostic);
#endif
