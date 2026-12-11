/*
 * sr921 blockapp — LD_PRELOAD shim for vg-binding_tli (the MiGo Link app <-> VRC720 binding).
 *
 * When the flag file exists, eBUS *writes* the binding asks the router for are redirected to a
 * nonexistent D-Bus method: the router answers UnknownMethod, the binding reports the failure to
 * the backend, nothing reaches the bus. Reads (what the app displays) and the controller clock
 * sync (global regs 0x34/0x35) still pass. Other processes (our bridge) are untouched.
 *
 * No headers on purpose: built with an ARM hard-float gcc against nothing, symbols resolve at
 * runtime inside the glibc process (libgio/libglib/libc are already loaded by binding_tli).
 */
typedef unsigned long gsize;
typedef void GVariant;

extern GVariant *g_variant_get_child_value(GVariant *v, gsize i);
extern unsigned char g_variant_get_byte(GVariant *v);
extern gsize g_variant_n_children(GVariant *v);
extern const void *g_variant_get_fixed_array(GVariant *v, gsize *n, gsize elem);
extern void g_variant_unref(GVariant *v);
extern void *dlsym(void *h, const char *s);
extern int access(const char *p, int mode);
extern int dprintf(int fd, const char *fmt, ...);

#define RTLD_NEXT ((void *)-1l)
#define FLAG "/var/sr921-block-app"
#define BLOCKED "sr921_blocked_write"

static int eq(const char *a, const char *b) { while (*a && *a == *b) a++, b++; return *a == *b; }

/* params "(yyyyyayb)" = QQ ZZ PB SB NN data[] expect_answer */
static int is_write(GVariant *p) {
    if (!p || g_variant_n_children(p) < 6) return 0;
    GVariant *c;
    c = g_variant_get_child_value(p, 2); unsigned pb = g_variant_get_byte(c); g_variant_unref(c);
    c = g_variant_get_child_value(p, 3); unsigned sb = g_variant_get_byte(c); g_variant_unref(c);
    c = g_variant_get_child_value(p, 5);
    gsize n = 0; const unsigned char *d = g_variant_get_fixed_array(c, &n, 1);
    int w = 0;
    if (pb == 0xb5 && sb == 0x24 && n >= 5 && d[0] == 2 && d[1] == 1)        /* register write */
        w = !(d[2] == 0 && d[3] == 0 && (d[4] == 0x34 || d[4] == 0x35));     /* keep clock sync */
    /* ponytail: b555 = timer programs; a3/a4/a5 seen as reads, anything else treated as write */
    else if (pb == 0xb5 && sb == 0x55 && n >= 1)
        w = !(d[0] == 0xa3 || d[0] == 0xa4 || d[0] == 0xa5);
    g_variant_unref(c);
    return w;
}

static const char *route(const char *method, GVariant *p) {
    if (method && eq(method, "send_outbound_request") && access(FLAG, 0) == 0 && is_write(p)) {
        dprintf(2, "[sr921-blockapp] ecriture appli bloquee\n");
        return BLOCKED;
    }
    return method;
}

typedef void (*call_fn)(void *, const char *, GVariant *, int, int, void *, void *, void *);
void g_dbus_proxy_call(void *proxy, const char *method, GVariant *p, int flags, int timeout,
                       void *cancellable, void *cb, void *user_data) {
    static call_fn real;
    if (!real) real = (call_fn)dlsym(RTLD_NEXT, "g_dbus_proxy_call");
    real(proxy, route(method, p), p, flags, timeout, cancellable, cb, user_data);
}

typedef GVariant *(*sync_fn)(void *, const char *, GVariant *, int, int, void *, void **);
GVariant *g_dbus_proxy_call_sync(void *proxy, const char *method, GVariant *p, int flags,
                                 int timeout, void *cancellable, void **error) {
    static sync_fn real;
    if (!real) real = (sync_fn)dlsym(RTLD_NEXT, "g_dbus_proxy_call_sync");
    return real(proxy, route(method, p), p, flags, timeout, cancellable, error);
}
