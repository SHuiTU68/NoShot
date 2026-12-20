/*
 * NoShot Zygisk freestanding C runtime.
 *
 * The module is mapped into arbitrary Android processes by the Zygisk host and
 * must not import a single dynamic symbol. This file therefore issues raw
 * syscalls for file I/O, time, sockets and logd, with no libc headers or
 * startup code. Rust code calls these helpers through the extern "C" ABI.
 */

typedef unsigned char u8;
typedef unsigned short u16;
typedef unsigned int u32;
typedef unsigned long long u64;
typedef signed char i8;
typedef signed short i16;
typedef signed int i32;
typedef signed long long i64;
typedef __SIZE_TYPE__ usize;
typedef __PTRDIFF_TYPE__ isize;

#if defined(__x86_64__)
#define NR_openat 257
#define NR_close 3
#define NR_read 0
#define NR_write 1
#define NR_clock_gettime 228
#define NR_gettid 186
#define NR_getpid 39
#define NR_socket 41
#define NR_connect 42
#define NR_sendto 44
#define NR_statx 332
#define NR_exit 60
#elif defined(__aarch64__)
#define NR_openat 56
#define NR_close 57
#define NR_read 63
#define NR_write 64
#define NR_clock_gettime 113
#define NR_gettid 178
#define NR_getpid 172
#define NR_socket 198
#define NR_connect 203
#define NR_sendto 206
#define NR_statx 291
#define NR_exit 93
#elif defined(__arm__)
#define NR_openat 322
#define NR_close 6
#define NR_read 3
#define NR_write 4
#define NR_clock_gettime 263
#define NR_gettid 224
#define NR_getpid 20
#define NR_socket 281
#define NR_connect 283
#define NR_sendto 290
#define NR_statx 397
#define NR_exit 1
#elif defined(__i386__)
#define NR_openat 295
#define NR_close 6
#define NR_read 3
#define NR_write 4
#define NR_clock_gettime 265
#define NR_gettid 224
#define NR_getpid 20
#define NR_socket 359
#define NR_connect 362
#define NR_sendto 369
#define NR_statx 383
#define NR_exit 1
#else
#error "unsupported architecture"
#endif

#define EINTR 4
#define AT_FDCWD (-100)
#define O_RDONLY 0
#define O_WRONLY 1
#define O_CREAT 0100
#define O_TRUNC 01000
#define O_APPEND 02000
#define O_CLOEXEC 02000000
#define AF_UNIX 1
#define SOCK_DGRAM 2
#define SOCK_NONBLOCK 04000
#define SOCK_CLOEXEC 02000000
#define CLOCK_REALTIME 0
#define CLOCK_MONOTONIC 1
#define STATX_MTIME 0x40
#define MAX_PATH 512

static long syscall6(long n, long a0, long a1, long a2, long a3, long a4, long a5) {
#if defined(__x86_64__)
    long ret;
    register long r10 __asm__("r10") = a3;
    register long r8 __asm__("r8") = a4;
    register long r9 __asm__("r9") = a5;
    __asm__ volatile(
        "syscall"
        : "=a"(ret)
        : "a"(n), "D"(a0), "S"(a1), "d"(a2), "r"(r10), "r"(r8), "r"(r9)
        : "rcx", "r11", "memory");
    return ret;
#elif defined(__aarch64__)
    register long x0 __asm__("x0") = a0;
    register long x1 __asm__("x1") = a1;
    register long x2 __asm__("x2") = a2;
    register long x3 __asm__("x3") = a3;
    register long x4 __asm__("x4") = a4;
    register long x5 __asm__("x5") = a5;
    register long x8 __asm__("x8") = n;
    __asm__ volatile(
        "svc #0"
        : "+r"(x0)
        : "r"(x1), "r"(x2), "r"(x3), "r"(x4), "r"(x5), "r"(x8)
        : "memory");
    return x0;
#elif defined(__arm__)
    register long r0 __asm__("r0") = a0;
    register long r1 __asm__("r1") = a1;
    register long r2 __asm__("r2") = a2;
    register long r3 __asm__("r3") = a3;
    register long r4 __asm__("r4") = a4;
    register long r5 __asm__("r5") = a5;
    register long r7 __asm__("r7") = n;
    __asm__ volatile(
        "svc #0"
        : "+r"(r0)
        : "r"(r1), "r"(r2), "r"(r3), "r"(r4), "r"(r5), "r"(r7)
        : "memory");
    return r0;
#elif defined(__i386__)
    long ret;
    register long ebx __asm__("ebx") = a0;
    register long ecx __asm__("ecx") = a1;
    register long edx __asm__("edx") = a2;
    register long esi __asm__("esi") = a3;
    register long edi __asm__("edi") = a4;
    register long ebp __asm__("ebp") = a5;
    __asm__ volatile(
        "int $0x80"
        : "=a"(ret)
        : "a"(n), "r"(ebx), "r"(ecx), "r"(edx), "r"(esi), "r"(edi), "r"(ebp)
        : "memory");
    return ret;
#endif
}

static long syscall4(long n, long a0, long a1, long a2, long a3) {
    return syscall6(n, a0, a1, a2, a3, 0, 0);
}

static long syscall3(long n, long a0, long a1, long a2) {
    return syscall6(n, a0, a1, a2, 0, 0, 0);
}

static long syscall2(long n, long a0, long a1) {
    return syscall6(n, a0, a1, 0, 0, 0, 0);
}

static long syscall1(long n, long a0) {
    return syscall6(n, a0, 0, 0, 0, 0, 0);
}

static long syscall0(long n) {
    return syscall6(n, 0, 0, 0, 0, 0, 0);
}

static void copy_bytes(void *dst, const void *src, usize n) {
    u8 *d = (u8 *)dst;
    const u8 *s = (const u8 *)src;
    for (usize i = 0; i < n; i++) d[i] = s[i];
}

static void zero_bytes(void *dst, usize n) {
    u8 *d = (u8 *)dst;
    for (usize i = 0; i < n; i++) d[i] = 0;
}

static int make_zpath(const u8 *path, usize len, char *out) {
    if (path == 0 || len >= MAX_PATH) return 0;
    copy_bytes(out, path, len);
    out[len] = 0;
    return 1;
}

/* Compiler may emit calls to these for slice/array copies in freestanding
 * builds; provide local definitions so no libc symbol is ever imported. */
void *memcpy(void *dst, const void *src, usize n) {
    copy_bytes(dst, src, n);
    return dst;
}

void *memset(void *dst, int c, usize n) {
    u8 *d = (u8 *)dst;
    for (usize i = 0; i < n; i++) d[i] = (u8)c;
    return dst;
}

void *memmove(void *dst, const void *src, usize n) {
    u8 *d = (u8 *)dst;
    const u8 *s = (const u8 *)src;
    if (d < s) {
        for (usize i = 0; i < n; i++) d[i] = s[i];
    } else if (d > s) {
        for (usize i = n; i > 0; i--) d[i - 1] = s[i - 1];
    }
    return dst;
}

int memcmp(const void *a, const void *b, usize n) {
    const u8 *x = (const u8 *)a;
    const u8 *y = (const u8 *)b;
    for (usize i = 0; i < n; i++) {
        if (x[i] != y[i]) return (int)x[i] - (int)y[i];
    }
    return 0;
}

usize strlen(const char *s) {
    usize n = 0;
    while (s[n] != 0) n++;
    return n;
}

int strcmp(const char *a, const char *b) {
    while (*a != 0 && *a == *b) {
        a++;
        b++;
    }
    return (int)(u8)*a - (int)(u8)*b;
}

long noshot_getpid(void) {
    return syscall0(NR_getpid);
}

long noshot_gettid(void) {
    return syscall0(NR_gettid);
}

void noshot_exit(int code) {
    syscall1(NR_exit, code);
    for (;;) {
    }
}

int noshot_open_read(const u8 *path, usize len) {
    char z[MAX_PATH];
    if (!make_zpath(path, len, z)) return -1;
    long rc = syscall4(NR_openat, AT_FDCWD, (long)z, O_RDONLY | O_CLOEXEC, 0);
    if (rc < 0) return -1;
    return (int)rc;
}

void noshot_close(int fd) {
    if (fd >= 0) syscall1(NR_close, fd);
}

long noshot_read(int fd, void *buf, usize len) {
    for (;;) {
        long rc = syscall3(NR_read, fd, (long)buf, (long)len);
        if (rc == -EINTR) continue;
        if (rc < 0) return -1;
        return rc;
    }
}

int noshot_write_all(int fd, const void *buf, usize len) {
    const u8 *p = (const u8 *)buf;
    usize off = 0;
    while (off < len) {
        long rc = syscall3(NR_write, fd, (long)(p + off), (long)(len - off));
        if (rc == -EINTR) continue;
        if (rc <= 0) return 0;
        off += (usize)rc;
    }
    return 1;
}

static int write_all_fd(int fd, const u8 *buf, usize len) {
    return noshot_write_all(fd, buf, len);
}

int noshot_write_file(const u8 *path, usize plen, const u8 *buf, usize len) {
    char z[MAX_PATH];
    if (!make_zpath(path, plen, z)) return 0;
    long rc = syscall4(NR_openat, AT_FDCWD, (long)z,
                       O_WRONLY | O_CREAT | O_TRUNC | O_CLOEXEC, 0644);
    if (rc < 0) return 0;
    int fd = (int)rc;
    int ok = write_all_fd(fd, buf, len);
    noshot_close(fd);
    return ok;
}

int noshot_append_file(const u8 *path, usize plen, const u8 *buf, usize len) {
    char z[MAX_PATH];
    if (!make_zpath(path, plen, z)) return 0;
    long rc = syscall4(NR_openat, AT_FDCWD, (long)z,
                       O_WRONLY | O_CREAT | O_APPEND | O_CLOEXEC, 0644);
    if (rc < 0) return 0;
    int fd = (int)rc;
    int ok = write_all_fd(fd, buf, len);
    noshot_close(fd);
    return ok;
}

int noshot_exists(const u8 *path, usize plen) {
    int fd = noshot_open_read(path, plen);
    if (fd < 0) return 0;
    noshot_close(fd);
    return 1;
}

struct statx_timestamp {
    i64 sec;
    u32 nsec;
    i32 reserved;
};

struct statx_buf {
    u32 mask;
    u32 blksize;
    u64 attributes;
    u32 nlink;
    u32 uid;
    u32 gid;
    u16 mode;
    u16 spare0;
    u64 ino;
    u64 size;
    u64 blocks;
    u64 attributes_mask;
    struct statx_timestamp atime;
    struct statx_timestamp btime;
    struct statx_timestamp ctime;
    struct statx_timestamp mtime;
    u32 rdev_major;
    u32 rdev_minor;
    u32 dev_major;
    u32 dev_minor;
    u64 mnt_id;
    u32 dio_mem_align;
    u32 dio_offset_align;
    u64 spare3[12];
};

/* Modification time in nanoseconds, or -1 when statx fails. */
i64 noshot_mtime_ns(const u8 *path, usize plen) {
    char z[MAX_PATH];
    if (!make_zpath(path, plen, z)) return -1;
    struct statx_buf st;
    zero_bytes(&st, sizeof(st));
    long rc = syscall6(NR_statx, AT_FDCWD, (long)z, 0, STATX_MTIME, (long)&st, 0);
    if (rc < 0) return -1;
    return st.mtime.sec * 1000000000LL + (i64)st.mtime.nsec;
}

i64 noshot_clock_monotonic_ns(void) {
#if defined(__arm__) || defined(__i386__)
    struct {
        i32 sec;
        i32 nsec;
    } ts;
    zero_bytes(&ts, sizeof(ts));
    long rc = syscall2(NR_clock_gettime, CLOCK_MONOTONIC, (long)&ts);
    if (rc < 0) return 0;
    return (i64)ts.sec * 1000000000LL + (i64)ts.nsec;
#else
    struct {
        i64 sec;
        i64 nsec;
    } ts;
    zero_bytes(&ts, sizeof(ts));
    long rc = syscall2(NR_clock_gettime, CLOCK_MONOTONIC, (long)&ts);
    if (rc < 0) return 0;
    return ts.sec * 1000000000LL + ts.nsec;
#endif
}

static void realtime_now(u32 *sec, u32 *nsec) {
#if defined(__arm__) || defined(__i386__)
    struct {
        i32 sec;
        i32 nsec;
    } ts;
    zero_bytes(&ts, sizeof(ts));
    if (syscall2(NR_clock_gettime, CLOCK_REALTIME, (long)&ts) >= 0) {
        *sec = (u32)ts.sec;
        *nsec = (u32)ts.nsec;
    }
#else
    struct {
        i64 sec;
        i64 nsec;
    } ts;
    zero_bytes(&ts, sizeof(ts));
    if (syscall2(NR_clock_gettime, CLOCK_REALTIME, (long)&ts) >= 0) {
        *sec = (u32)ts.sec;
        *nsec = (u32)ts.nsec;
    }
#endif
}

static void put_u16_le(u8 *p, u16 v) {
    p[0] = (u8)(v & 0xff);
    p[1] = (u8)((v >> 8) & 0xff);
}

static void put_u32_le(u8 *p, u32 v) {
    p[0] = (u8)(v & 0xff);
    p[1] = (u8)((v >> 8) & 0xff);
    p[2] = (u8)((v >> 16) & 0xff);
    p[3] = (u8)((v >> 24) & 0xff);
}

struct sockaddr_un_buf {
    u16 sun_family;
    char sun_path[108];
};

/* Sends one log record to logd over /dev/socket/logdw, wire-compatible with
 * liblog: 11-byte packed header, priority byte, "NoShot", NUL, message, NUL. */
void noshot_log_send(int prio, const u8 *msg, usize len) {
    static const char socket_path[] = "/dev/socket/logdw";
    static const char tag[] = "NoShot";

    struct sockaddr_un_buf addr;
    zero_bytes(&addr, sizeof(addr));
    addr.sun_family = AF_UNIX;
    copy_bytes(addr.sun_path, socket_path, sizeof(socket_path));

    long rc = syscall3(NR_socket, AF_UNIX,
                       SOCK_DGRAM | SOCK_CLOEXEC | SOCK_NONBLOCK, 0);
    if (rc < 0) return;
    int fd = (int)rc;

    rc = syscall3(NR_connect, fd, (long)&addr, (long)sizeof(addr));
    if (rc < 0) {
        noshot_close(fd);
        return;
    }

    u32 sec = 0;
    u32 nsec = 0;
    realtime_now(&sec, &nsec);

    u8 buf[832];
    zero_bytes(buf, sizeof(buf));
    buf[0] = 0;
    put_u16_le(buf + 1, (u16)noshot_gettid());
    put_u32_le(buf + 3, sec);
    put_u32_le(buf + 7, nsec);
    buf[11] = (u8)prio;
    copy_bytes(buf + 12, tag, sizeof(tag) - 1);
    const usize body = 12 + (sizeof(tag) - 1) + 1;
    usize n = len;
    if (n > sizeof(buf) - body - 1) n = sizeof(buf) - body - 1;
    if (msg != 0 && n > 0) copy_bytes(buf + body, msg, n);
    buf[body + n] = 0;

    syscall6(NR_sendto, fd, (long)buf, (long)(body + n + 1), 0, 0, 0);
    noshot_close(fd);
}
