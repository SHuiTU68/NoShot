//! `allow.list` / `settings.conf` parsing.
//!
//! The on-disk shape is line based so both sides can share a file:
//!
//! ```text
//! # noshot:1:2
//! # ui:com.example.app|u0
//! com.example.app
//! com.example.bank
//! ```
//!
//! Lines starting with '#' are comments. `# noshot:<ver>` marks a deliberately
//! written file (an empty one included), and `# noshot:<ver>:<n>` additionally
//! declares how many entries were written so a truncated write can be
//! detected. `# ui:` lines carry the WebUI's per-user selection and are
//! ignored by the native side.
//!
//! Besides plain package names we accept `pkg|u999` for a per-user rule and
//! `pkg|client` / `pkg|u999|client` to keep that app on the in-process hook.

pub const MAX_CONFIG_BYTES: usize = 1 << 20;
pub const MAX_SYSTEM_UIDS: usize = 512;
pub const MAX_SYSTEM_PKGS: usize = 64;
pub const MAX_PKG_BYTES: usize = 96;
pub const MAX_TARGETS: usize = 1024;

pub const TARGET_PATHS: [&str; 2] = [
    "/data/adb/noshot_zygisk/allow.list",
    "/data/adb/modules/noshot_zygisk/allow.list",
];

pub const SETTINGS_PATHS: [&str; 2] = [
    "/data/adb/noshot_zygisk/settings.conf",
    "/data/adb/modules/noshot_zygisk/settings.conf",
];

/// State files system_server can read and write on its own.
pub const MODE_PATH: &str = "/data/system/noshot_mode";
/// Selection resolved by the root side (uid list), the only copy system_server
/// is able to read.
pub const PLAN_PATH: &str = "/data/system/noshot_plan";
/// system_server's state copied where app processes can read it. Same fallback
/// order as the config files: some ROMs deny zygote access to /data/adb.
pub const APP_MODE_PATHS: [&str; 3] = [
    "/data/system/noshot_mode",
    "/data/adb/noshot_zygisk/mode",
    "/data/adb/modules/noshot_zygisk/mode",
];
pub const ATTEMPT_PATH: &str = "/data/system/noshot_attempt";
pub const DISABLE_PATH: &str = "/data/system/noshot_disable";

/// User-visible switch; system_server cannot read /data/adb, the companion
/// folds it into the `hook` flag it reports.
pub const USER_DISABLE_PATH: &str = "/data/adb/noshot_zygisk/disable_system";

pub const FLAG_SECURE: i32 = 0x2000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    System,
    Client,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::System => "system",
            Mode::Client => "client",
        }
    }
}

#[derive(Clone, Copy)]
pub struct Target {
    pub pkg_off: u32,
    pub pkg_len: u16,
    /// -1 = all users, otherwise the Android user id (e.g. 0 or 999)
    pub user: i32,
    pub mode: Mode,
}

pub struct TargetSet {
    pub items: [Target; MAX_TARGETS],
    pub len: usize,
}

pub const EMPTY_TARGETS: TargetSet = TargetSet {
    items: [Target {
        pkg_off: 0,
        pkg_len: 0,
        user: -1,
        mode: Mode::System,
    }; MAX_TARGETS],
    len: 0,
};

impl TargetSet {
    pub fn new() -> Self {
        EMPTY_TARGETS
    }

    pub fn pkg<'a>(&self, text: &'a [u8], t: &Target) -> &'a [u8] {
        let start = t.pkg_off as usize;
        let end = start + t.pkg_len as usize;
        if end <= text.len() && start <= end {
            &text[start..end]
        } else {
            &[]
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Patch mode of the first matching rule; None when the app is not selected.
    pub fn mode_of(&self, text: &[u8], pkg: &[u8], uid: i32) -> Option<Mode> {
        let user = user_id_of(uid);
        for i in 0..self.len {
            let t = &self.items[i];
            if self.pkg(text, t) != pkg {
                continue;
            }
            if t.user >= 0 && t.user as u32 != user {
                continue;
            }
            return Some(t.mode);
        }
        None
    }

    pub fn matches(&self, text: &[u8], pkg: &[u8], uid: i32) -> bool {
        self.mode_of(text, pkg, uid).is_some()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureGuard {
    Off,
    Observe,
    On,
}

impl CaptureGuard {
    pub fn parse(v: &[u8]) -> Self {
        if ascii_eq_ignore_case(v, b"observe") {
            return CaptureGuard::Observe;
        }
        let on = v == b"1" || ascii_eq_ignore_case(v, b"true") || ascii_eq_ignore_case(v, b"on");
        if on {
            CaptureGuard::On
        } else {
            CaptureGuard::Off
        }
    }
}

#[derive(Clone, Copy)]
pub struct Settings {
    pub flag_secure: bool,
    pub surface_secure: bool,
    pub detect_guard: bool,
    pub system_hook: bool,
    pub log: bool,
    pub capture_guard: CaptureGuard,
}

pub const DEFAULT_SETTINGS: Settings = Settings {
    flag_secure: true,
    surface_secure: true,
    detect_guard: true,
    system_hook: true,
    log: true,
    capture_guard: CaptureGuard::Off,
};

/// `SYSCONF` reply from the root companion: the resolved inputs of the
/// system_server side. Fixed storage, never allocated.
#[derive(Clone, Copy)]
pub struct SystemConf {
    pub hook: bool,
    pub log: bool,
    pub gen: i64,
    pub capture: CaptureGuard,
    pub uid_count: usize,
    pub pkg_count: usize,
    pub uids: [u32; MAX_SYSTEM_UIDS],
    pub pkgs: [[u8; MAX_PKG_BYTES]; MAX_SYSTEM_PKGS],
    pub pkg_lens: [u8; MAX_SYSTEM_PKGS],
}

pub const EMPTY_SYSTEM_CONF: SystemConf = SystemConf {
    hook: true,
    log: true,
    gen: 0,
    capture: CaptureGuard::Off,
    uid_count: 0,
    pkg_count: 0,
    uids: [0; MAX_SYSTEM_UIDS],
    pkgs: [[0; MAX_PKG_BYTES]; MAX_SYSTEM_PKGS],
    pkg_lens: [0; MAX_SYSTEM_PKGS],
};

impl SystemConf {
    pub fn new() -> Self {
        EMPTY_SYSTEM_CONF
    }

    pub fn pkg_at(&self, i: usize) -> &[u8] {
        let n = self.pkg_lens[i] as usize;
        &self.pkgs[i][0..n.min(MAX_PKG_BYTES)]
    }

    pub fn add_uid(&mut self, uid: u32) {
        if self.uid_count == MAX_SYSTEM_UIDS {
            return;
        }
        for i in 0..self.uid_count {
            if self.uids[i] == uid {
                return;
            }
        }
        self.uids[self.uid_count] = uid;
        self.uid_count += 1;
    }

    pub fn add_pkg(&mut self, pkg: &[u8]) {
        if self.pkg_count == MAX_SYSTEM_PKGS || pkg.is_empty() || pkg.len() > MAX_PKG_BYTES {
            return;
        }
        for i in 0..self.pkg_count {
            if self.pkg_at(i) == pkg {
                return;
            }
        }
        self.pkgs[self.pkg_count][0..pkg.len()].copy_from_slice(pkg);
        self.pkg_lens[self.pkg_count] = pkg.len() as u8;
        self.pkg_count += 1;
    }

    pub fn has_uid(&self, uid: u32) -> bool {
        for i in 0..self.uid_count {
            if self.uids[i] == uid {
                return true;
            }
        }
        false
    }

    /// Window layer names carry "<pkg>/<activity>"; used when the metadata
    /// owner is unavailable.
    pub fn name_matches(&self, name: &[u8]) -> bool {
        for i in 0..self.pkg_count {
            let p = self.pkg_at(i);
            if let Some(at) = find_sub(name, p) {
                let end = at + p.len();
                if end == name.len()
                    || name[end] == b'/'
                    || name[end] == b' '
                    || name[end] == b':'
                {
                    return true;
                }
            }
        }
        false
    }
}

pub fn parse_system_conf(text: &[u8]) -> SystemConf {
    let mut out = SystemConf::new();
    for raw in text.split(|&c| c == b'\n') {
        let line = trim(raw, b" \t\r");
        let Some(eq) = find_byte(line, b'=') else {
            continue;
        };
        let key = &line[0..eq];
        let val = &line[eq + 1..];
        if key == b"hook" {
            out.hook = val == b"1";
        } else if key == b"log" {
            out.log = val == b"1";
        } else if key == b"capture" {
            out.capture = CaptureGuard::parse(val);
        } else if key == b"gen" {
            out.gen = parse_i64(val).unwrap_or(0);
        } else if key == b"uid" {
            if let Some(uid) = parse_u32(val) {
                out.add_uid(uid);
            }
        } else if key == b"pkg" {
            if is_package_name(val) {
                out.add_pkg(val);
            }
        }
    }
    out
}

pub struct ParseResult {
    pub valid: bool,
    pub magic: bool,
    pub declared: Option<usize>,
    pub counted: usize,
}

/// Parse an `allow.list` body into `out`. Target package slices are stored as
/// offsets into `text`, so `text` must outlive `out`.
pub fn parse_targets(text: &[u8], out: &mut TargetSet) -> ParseResult {
    out.len = 0;
    let mut magic = false;
    let mut declared: Option<usize> = None;
    let mut counted: usize = 0;
    let base = text.as_ptr() as usize;

    for raw in text.split(|&c| c == b'\n') {
        let line = trim(raw, b" \t\r");
        if line.is_empty() {
            continue;
        }

        if line[0] == b'#' {
            if starts_with(line, b"# ui:") {
                // The WebUI writes one "# ui:<pkg>|u<id>" line per selection
                // and includes those lines in the magic counter.
                counted += 1;
            } else if starts_with(line, b"# noshot:") {
                magic = true;
                let rest = &line[b"# noshot:".len()..];
                if let Some(ci) = find_byte(rest, b':') {
                    declared = parse_usize(&rest[ci + 1..]);
                }
            }
            continue;
        }

        let mut pkg: &[u8] = line;
        let mut user: Option<u32> = None;
        let mut mode = Mode::System;
        if let Some(bar) = find_byte(line, b'|') {
            pkg = trim(&line[0..bar], b" \t");
            let mut rest = &line[bar + 1..];
            while !rest.is_empty() {
                let (field_raw, next_rest) = match find_byte(rest, b'|') {
                    Some(n) => (&rest[0..n], &rest[n + 1..]),
                    None => (rest, &rest[rest.len()..]),
                };
                let field = trim(field_raw, b" \t");
                rest = next_rest;
                if field.is_empty() {
                    continue;
                }
                if ascii_eq_ignore_case(field, b"client") {
                    mode = Mode::Client;
                } else if let Some(u) = parse_user_suffix(field) {
                    user = Some(u);
                } else {
                    pkg = &[];
                    break;
                }
            }
        }
        if !is_package_name(pkg) {
            continue;
        }
        if out.len < MAX_TARGETS {
            out.items[out.len] = Target {
                pkg_off: (pkg.as_ptr() as usize - base) as u32,
                pkg_len: pkg.len() as u16,
                user: match user {
                    Some(u) => u as i32,
                    None => -1,
                },
                mode,
            };
            out.len += 1;
        }
        counted += 1;
    }

    let count_ok = match declared {
        Some(d) => d == counted,
        None => true,
    };
    ParseResult {
        valid: (magic || out.len > 0) && count_ok,
        magic,
        declared,
        counted,
    }
}

pub fn is_package_name(s: &[u8]) -> bool {
    if s.is_empty() || s.len() > 255 {
        return false;
    }
    let mut dots: usize = 0;
    let mut prev_dot = true; // disallow leading '.'
    for &c in s {
        if c == b'.' {
            if prev_dot {
                return false;
            }
            prev_dot = true;
            dots += 1;
        } else if c == b'_'
            || c.is_ascii_digit()
            || (c >= b'a' && c <= b'z')
            || (c >= b'A' && c <= b'Z')
        {
            prev_dot = false;
        } else {
            return false;
        }
    }
    dots >= 1 && !prev_dot
}

fn parse_user_suffix(rest: &[u8]) -> Option<u32> {
    // rest is the part after '|', e.g. "u999"
    if rest.len() < 2 || rest[0] != b'u' {
        return None;
    }
    parse_u32(&rest[1..])
}

pub fn parse_settings(text: &[u8]) -> Settings {
    let mut s = DEFAULT_SETTINGS;
    for raw in text.split(|&c| c == b'\n') {
        let line = trim(raw, b" \t\r");
        if line.is_empty() || line[0] == b'#' {
            continue;
        }
        let Some(eq) = find_byte(line, b'=') else {
            continue;
        };
        let key = trim(&line[0..eq], b" \t");
        let val = trim(&line[eq + 1..], b" \t");
        let on = val == b"1"
            || ascii_eq_ignore_case(val, b"true")
            || ascii_eq_ignore_case(val, b"on");
        if key == b"flag_secure" {
            s.flag_secure = on;
        } else if key == b"surface_secure" {
            s.surface_secure = on;
        } else if key == b"detect_guard" {
            s.detect_guard = on;
        } else if key == b"system_hook" {
            s.system_hook = on;
        } else if key == b"log" {
            s.log = on;
        } else if key == b"capture_guard" {
            s.capture_guard = CaptureGuard::parse(val);
        }
    }
    s
}

/// Package part of a zygote process name: "com.foo:remote" -> "com.foo".
pub fn package_of(process_name: &[u8]) -> &[u8] {
    match find_byte(process_name, b':') {
        Some(i) => &process_name[0..i],
        None => process_name,
    }
}

pub fn user_id_of(uid: i32) -> u32 {
    if uid < 0 {
        0
    } else {
        (uid as u32) / 100000
    }
}

// ---------------------------------------------------------------------------
// byte helpers (no_std, no allocation)
// ---------------------------------------------------------------------------

pub fn trim<'a>(s: &'a [u8], chars: &[u8]) -> &'a [u8] {
    let mut start = 0;
    let mut end = s.len();
    while start < end && contains_byte(chars, s[start]) {
        start += 1;
    }
    while end > start && contains_byte(chars, s[end - 1]) {
        end -= 1;
    }
    &s[start..end]
}

fn contains_byte(chars: &[u8], c: u8) -> bool {
    for &x in chars {
        if x == c {
            return true;
        }
    }
    false
}

pub fn find_byte(s: &[u8], needle: u8) -> Option<usize> {
    for (i, &c) in s.iter().enumerate() {
        if c == needle {
            return Some(i);
        }
    }
    None
}

pub fn find_sub(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    for i in 0..=(haystack.len() - needle.len()) {
        if &haystack[i..i + needle.len()] == needle {
            return Some(i);
        }
    }
    None
}

pub fn starts_with(s: &[u8], prefix: &[u8]) -> bool {
    s.len() >= prefix.len() && &s[..prefix.len()] == prefix
}

pub fn ascii_eq_ignore_case(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    for i in 0..a.len() {
        if a[i].to_ascii_lowercase() != b[i].to_ascii_lowercase() {
            return false;
        }
    }
    true
}

pub fn parse_u32(s: &[u8]) -> Option<u32> {
    if s.is_empty() {
        return None;
    }
    let mut v: u64 = 0;
    for &c in s {
        if !c.is_ascii_digit() {
            return None;
        }
        v = v * 10 + (c - b'0') as u64;
        if v > u32::MAX as u64 {
            return None;
        }
    }
    Some(v as u32)
}

fn parse_usize(s: &[u8]) -> Option<usize> {
    if s.is_empty() {
        return None;
    }
    let mut v: u64 = 0;
    for &c in s {
        if !c.is_ascii_digit() {
            return None;
        }
        v = v * 10 + (c - b'0') as u64;
        if v > usize::MAX as u64 {
            return None;
        }
    }
    Some(v as usize)
}

pub fn parse_i64(s: &[u8]) -> Option<i64> {
    if s.is_empty() {
        return None;
    }
    let (neg, digits) = if s[0] == b'-' {
        (true, &s[1..])
    } else if s[0] == b'+' {
        (false, &s[1..])
    } else {
        (false, s)
    };
    if digits.is_empty() {
        return None;
    }
    let mut v: u64 = 0;
    for &c in digits {
        if !c.is_ascii_digit() {
            return None;
        }
        v = v.checked_mul(10)?.checked_add((c - b'0') as u64)?;
    }
    if neg {
        if v > (i64::MAX as u64) + 1 {
            return None;
        }
        if v == (i64::MAX as u64) + 1 {
            Some(i64::MIN)
        } else {
            Some(-(v as i64))
        }
    } else if v > i64::MAX as u64 {
        None
    } else {
        Some(v as i64)
    }
}

pub fn parse_u64(s: &[u8]) -> Option<u64> {
    if s.is_empty() {
        return None;
    }
    let mut v: u64 = 0;
    for &c in s {
        if !c.is_ascii_digit() {
            return None;
        }
        v = v.checked_mul(10)?.checked_add((c - b'0') as u64)?;
    }
    Some(v)
}

// ---------------------------------------------------------------------------
// tests (run with: cargo test)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> (TargetSet, ParseResult) {
        let mut set = TargetSet::new();
        let r = parse_targets(text.as_bytes(), &mut set);
        (set, r)
    }

    #[test]
    fn parses_packages_comments_and_magic() {
        let text = "# noshot:1:4\n# ui:com.a|u0\ncom.a\ncom.b.c\n# random comment\ncom.d_e.f1\n";
        let (set, r) = parse(text);
        assert!(r.valid);
        assert_eq!(set.len, 3);
        assert_eq!(set.pkg(text.as_bytes(), &set.items[1]), b"com.b.c");
        assert_eq!(set.items[1].user, -1);
    }

    #[test]
    fn rejects_truncated_write() {
        let (_, r) = parse("# noshot:1:4\ncom.a\ncom.b\n");
        assert!(!r.valid);
    }

    #[test]
    fn empty_but_deliberate_file_is_valid() {
        let (set, r) = parse("# noshot:1:0\n");
        assert!(r.valid);
        assert_eq!(set.len, 0);
    }

    #[test]
    fn per_user_rule() {
        let text = "# noshot:1:1\ncom.bank|u999\n";
        let (set, r) = parse(text);
        assert!(r.valid);
        assert_eq!(set.items[0].user, 999);
        assert!(set.matches(text.as_bytes(), b"com.bank", 999 * 100000 + 10123));
        assert!(!set.matches(text.as_bytes(), b"com.bank", 10123));
    }

    #[test]
    fn real_world_config_from_original_webui() {
        let text = "# noshot:1:2\n# ui:com.google.android.apps.authenticator2|u0\ncom.google.android.apps.authenticator2\n";
        let (set, r) = parse(text);
        assert!(r.valid);
        assert_eq!(set.len, 1);
    }

    #[test]
    fn invalid_package_names_are_ignored() {
        assert!(!is_package_name(b""));
        assert!(!is_package_name(b"nodots"));
        assert!(!is_package_name(b"com..a"));
        assert!(!is_package_name(b"com.a b"));
        assert!(is_package_name(b"com.example.app"));
    }

    #[test]
    fn process_name_package_extraction() {
        assert_eq!(package_of(b"com.foo:remote"), b"com.foo");
        assert_eq!(package_of(b"com.foo"), b"com.foo");
    }

    #[test]
    fn settings() {
        let s = parse_settings(b"# cfg\nflag_secure=0\nsurface_secure=true\ndetect_guard=off\nlog=1\n");
        assert!(!s.flag_secure);
        assert!(s.surface_secure);
        assert!(!s.detect_guard);
        assert!(s.log);
        assert!(s.system_hook);
        assert!(!parse_settings(b"system_hook=0\n").system_hook);
    }

    #[test]
    fn capture_guard_off_by_default() {
        assert_eq!(parse_settings(b"").capture_guard, CaptureGuard::Off);
        assert_eq!(parse_settings(b"capture_guard=observe\n").capture_guard, CaptureGuard::Observe);
        assert_eq!(parse_settings(b"capture_guard=1\n").capture_guard, CaptureGuard::On);
        assert_eq!(parse_settings(b"capture_guard=on\n").capture_guard, CaptureGuard::On);
        assert_eq!(parse_settings(b"capture_guard=0\n").capture_guard, CaptureGuard::Off);
        assert_eq!(parse_settings(b"capture_guard=bogus\n").capture_guard, CaptureGuard::Off);
    }

    #[test]
    fn plan_carries_capture_guard() {
        let c = parse_system_conf(b"hook=1\ncapture=observe\ngen=7\n");
        assert_eq!(c.capture, CaptureGuard::Observe);
        let c = parse_system_conf(b"hook=1\n");
        assert_eq!(c.capture, CaptureGuard::Off);
    }

    #[test]
    fn per_app_patch_mode() {
        let text = "# noshot:2:3\ncom.plain\ncom.bank|u999|client\ncom.player|client\n";
        let (set, r) = parse(text);
        assert!(r.valid);
        assert_eq!(set.len, 3);
        assert_eq!(set.items[0].mode, Mode::System);
        assert_eq!(set.items[1].mode, Mode::Client);
        assert_eq!(set.items[1].user, 999);
        assert_eq!(set.items[2].mode, Mode::Client);
        assert_eq!(set.mode_of(text.as_bytes(), b"com.player", 10123), Some(Mode::Client));
        assert_eq!(set.mode_of(text.as_bytes(), b"com.plain", 10123), Some(Mode::System));
        assert_eq!(set.mode_of(text.as_bytes(), b"com.other", 10123), None);
    }

    #[test]
    fn unknown_rule_suffix_drops_line() {
        let (set, r) = parse("# noshot:1:0\ncom.a|bogus\n");
        assert_eq!(set.len, 0);
        assert!(r.valid);
    }

    #[test]
    fn companion_system_config() {
        let c = parse_system_conf(b"hook=1\ngen=42\nuid=10123\nuid=10456\nuid=10123\npkg=com.bank\n");
        assert!(c.hook);
        assert_eq!(c.gen, 42);
        assert_eq!(c.uid_count, 2);
        assert!(c.has_uid(10456));
        assert!(!c.has_uid(999));
        assert_eq!(c.pkg_count, 1);
        assert!(c.name_matches(b"bank:com.bank/com.bank.Main"));
        assert!(!c.name_matches(b"com.banking.fake"));
        assert!(!parse_system_conf(b"hook=0\n").hook);
    }
}
