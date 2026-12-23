//! Classic-BPF assembler and the seccomp blocklist that bwrap installs with
//! `--seccomp <fd>`.
//!
//! The default is ALLOW: only kernel attack surface that no game needs gets an
//! errno, so the namespace, mount and seccomp calls of pressure-vessel and Wine
//! keep working. The levels are cumulative (low, medium, high). An unknown ABI
//! gets ENOSYS for every call. In audit mode a denied call is allowed and
//! logged by the kernel.

use Rule::{Deny, Personality, Socket};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum Level {
    Low,
    #[default]
    Medium,
    High,
}

impl Level {
    pub const ALL: [Level; 3] = [Level::Low, Level::Medium, Level::High];

    pub fn name(self) -> &'static str {
        match self {
            Level::Low => "low",
            Level::Medium => "medium",
            Level::High => "high",
        }
    }

    pub fn parse(name: &str) -> Option<Level> {
        Self::ALL.into_iter().find(|level| level.name() == name)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Enforce,
    Audit,
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Mode::Enforce => "enforce",
            Mode::Audit => "audit",
        }
    }
}

const ENOSYS: u32 = 38;
const EPERM: u32 = 1;
const EAFNOSUPPORT: u32 = 97;
const EPROTONOSUPPORT: u32 = 93;

const AUDIT_ARCH_X86_64: u32 = 0xc000_003e;
const AUDIT_ARCH_I386: u32 = 0x4000_0003;

const RET_ALLOW: u32 = 0x7fff_0000;
const RET_LOG: u32 = 0x7ffc_0000;
const RET_ERRNO: u32 = 0x0005_0000;

const OP_LOAD: u16 = 0x20;
const OP_JEQ: u16 = 0x15;
const OP_JGE: u16 = 0x35;
const OP_JA: u16 = 0x05;
const OP_RET: u16 = 0x06;

// struct seccomp_data { int nr; u32 arch; u64 ip; u64 args[6]; }
const DATA_NR: u32 = 0;
const DATA_ARCH: u32 = 4;
const DATA_ARG0_LOW: u32 = 16;
const DATA_ARG0_HIGH: u32 = 20;
const DATA_ARG2_LOW: u32 = 32;

/// x32 and negative syscall numbers start here.
const X32_SYSCALL_BIT: u32 = 0x4000_0000;

const AF_NETLINK: u32 = 16;
/// AF_UNIX, AF_INET, AF_INET6. AF_NETLINK passes with a listed protocol only.
const ALLOWED_FAMILIES: [u32; 3] = [1, 2, 10];
/// NETLINK_ROUTE and NETLINK_KOBJECT_UEVENT.
const ALLOWED_NETLINK_PROTOCOLS: [u32; 2] = [0, 15];

/// i386 multiplexer for every socket call. seccomp cannot read the family
/// behind its pointer argument, and 32-bit glibc needs it, so only `High`
/// closes its SYS_SOCKET call.
const I386_SOCKETCALL: u32 = 102;
const SOCKETCALL_SYS_SOCKET: u32 = 1;

const PER_LINUX: u32 = 0;
const ADDR_NO_RANDOMIZE: u32 = 0x0004_0000;
/// Reads the persona without a change. Userspace may sign-extend it.
const PERSONALITY_QUERY: u32 = 0xffff_ffff;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rule {
    Deny(u32),
    /// Only benign personas pass.
    Personality,
    /// Only the listed families and netlink protocols pass.
    Socket,
}

struct Syscall {
    name: &'static str,
    x86_64: u32,
    /// `None`: the architecture has no such call.
    i386: Option<u32>,
    level: Level,
    rule: Rule,
}

const fn call(name: &'static str, x86_64: u32, i386: u32, level: Level, rule: Rule) -> Syscall {
    Syscall {
        name,
        x86_64,
        i386: Some(i386),
        level,
        rule,
    }
}

const fn low(name: &'static str, x86_64: u32, i386: u32) -> Syscall {
    call(name, x86_64, i386, Level::Low, Deny(ENOSYS))
}

const fn medium(name: &'static str, x86_64: u32, i386: u32, rule: Rule) -> Syscall {
    call(name, x86_64, i386, Level::Medium, rule)
}

const fn high(name: &'static str, x86_64: u32, i386: u32, rule: Rule) -> Syscall {
    call(name, x86_64, i386, Level::High, rule)
}

/// The order is part of the compiled program.
const BLOCKED: &[Syscall] = &[
    // kernel keyring
    low("add_key", 248, 286),
    low("request_key", 249, 287),
    low("keyctl", 250, 288),
    low("bpf", 321, 357),
    low("kexec_load", 246, 283),
    Syscall {
        name: "kexec_file_load",
        x86_64: 320,
        i386: None,
        level: Level::Low,
        rule: Deny(ENOSYS),
    },
    // kernel modules
    low("init_module", 175, 128),
    low("finit_module", 313, 350),
    low("delete_module", 176, 129),
    // raw I/O ports
    low("iopl", 172, 110),
    low("ioperm", 173, 101),
    // administration of the host
    low("swapon", 167, 87),
    low("swapoff", 168, 115),
    low("acct", 163, 51),
    low("quotactl", 179, 131),
    low("reboot", 169, 88),
    low("syslog", 103, 103),
    low("settimeofday", 164, 79),
    low("clock_settime", 227, 264),
    low("clock_adjtime", 305, 343),
    low("adjtimex", 159, 124),
    // opens a file by a leaked handle, past every path-based limit
    low("open_by_handle_at", 304, 342),
    // new mount API
    low("open_tree", 428, 428),
    low("move_mount", 429, 429),
    low("fsopen", 430, 430),
    low("fsconfig", 431, 431),
    low("fsmount", 432, 432),
    low("fspick", 433, 433),
    low("mount_setattr", 442, 442),
    low("open_tree_attr", 467, 467),
    low("quotactl_fd", 443, 443),
    // legacy calls
    low("uselib", 134, 86),
    low("ustat", 136, 62),
    low("nfsservctl", 180, 169),
    low("_sysctl", 156, 149),
    // NUMA memory policy; EPERM as in flatpak
    medium("mbind", 237, 274, Deny(EPERM)),
    medium("set_mempolicy", 238, 276, Deny(EPERM)),
    medium("get_mempolicy", 239, 275, Deny(EPERM)),
    medium("migrate_pages", 256, 294, Deny(EPERM)),
    medium("move_pages", 279, 317, Deny(EPERM)),
    // EPERM is what vm.unprivileged_userfaultfd=0 gives
    medium("userfaultfd", 323, 374, Deny(EPERM)),
    medium("perf_event_open", 298, 336, Deny(EPERM)),
    // ENOSYS is what a kernel without io_uring gives
    medium("io_uring_setup", 425, 425, Deny(ENOSYS)),
    medium("io_uring_enter", 426, 426, Deny(ENOSYS)),
    medium("io_uring_register", 427, 427, Deny(ENOSYS)),
    medium("socket", 41, 359, Socket),
    medium("socketpair", 53, 360, Socket),
    high("ptrace", 101, 26, Deny(EPERM)),
    // glibc falls back to clone() on ENOSYS
    high("clone3", 435, 435, Deny(ENOSYS)),
    high("personality", 135, 136, Personality),
    high("name_to_handle_at", 303, 341, Deny(EPERM)),
    high("pidfd_getfd", 438, 438, Deny(EPERM)),
    high("process_madvise", 440, 440, Deny(EPERM)),
    high("set_mempolicy_home_node", 450, 450, Deny(EPERM)),
    high("memfd_secret", 447, 447, Deny(ENOSYS)),
];

/// Names of the calls that `level` blocks or filters.
pub fn blocked_names(level: Level) -> Vec<&'static str> {
    BLOCKED
        .iter()
        .filter(|entry| entry.level <= level)
        .map(|entry| entry.name)
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Label {
    X86_64,
    I386,
    Personality,
    PersonalityHigh,
    Socket,
    SocketNetlink,
    Socketcall,
    Deny(u32),
    Unsupported,
    Allow,
}

#[derive(Clone, Copy)]
enum Target {
    Next,
    To(Label),
}

use Target::{Next, To};

struct Instruction {
    label: Option<Label>,
    code: u16,
    k: u32,
    jt: Target,
    jf: Target,
}

fn load(offset: u32, label: Option<Label>) -> Instruction {
    Instruction {
        label,
        code: OP_LOAD,
        k: offset,
        jt: Next,
        jf: Next,
    }
}

fn jump(code: u16, k: u32, jt: Target, jf: Target) -> Instruction {
    Instruction {
        label: None,
        code,
        k,
        jt,
        jf,
    }
}

fn jeq(k: u32, jt: Target, jf: Target) -> Instruction {
    jump(OP_JEQ, k, jt, jf)
}

fn ret(value: u32, label: Label) -> Instruction {
    Instruction {
        label: Some(label),
        code: OP_RET,
        k: value,
        jt: Next,
        jf: Next,
    }
}

/// `struct sock_filter` entries, little-endian. Panics on a jump that classic
/// BPF cannot express: the program is constant, so a test finds it.
fn assemble(program: &[Instruction]) -> Vec<u8> {
    let displacement = |target: Target, from: usize| -> u32 {
        let Target::To(label) = target else { return 0 };
        let mut found = program
            .iter()
            .enumerate()
            .filter(|(_, instruction)| instruction.label == Some(label));
        let (index, _) = found.next().expect("seccomp label is defined");
        assert!(found.next().is_none(), "seccomp label is unique");
        u32::try_from(index - (from + 1)).expect("seccomp jump fits")
    };
    let mut bytes = Vec::with_capacity(program.len() * 8);
    for (index, instruction) in program.iter().enumerate() {
        let (jt, jf, k) = if instruction.code == OP_JA {
            (0, 0, displacement(instruction.jt, index))
        } else {
            let short = |target| {
                u8::try_from(displacement(target, index)).expect("seccomp jump is under 256")
            };
            (short(instruction.jt), short(instruction.jf), instruction.k)
        };
        bytes.extend_from_slice(&instruction.code.to_le_bytes());
        bytes.push(jt);
        bytes.push(jf);
        bytes.extend_from_slice(&k.to_le_bytes());
    }
    bytes
}

/// The compiled filter for `--seccomp <fd>`.
pub fn build(level: Level, mode: Mode) -> Vec<u8> {
    let entries: Vec<&Syscall> = BLOCKED.iter().filter(|e| e.level <= level).collect();
    let has = |rule: Rule| entries.iter().any(|entry| entry.rule == rule);
    let uses_personality = has(Personality);
    let uses_socket = has(Socket);
    let uses_eperm = uses_personality || has(Deny(EPERM));
    let blocks_socketcall = uses_socket && level == Level::High;
    let matched = |entry: &Syscall| match entry.rule {
        Deny(errno) => To(Label::Deny(errno)),
        Personality => To(Label::Personality),
        Socket => To(Label::Socket),
    };

    let mut program = vec![
        load(DATA_ARCH, None),
        jeq(AUDIT_ARCH_X86_64, To(Label::X86_64), Next),
        jeq(AUDIT_ARCH_I386, To(Label::I386), To(Label::Unsupported)),
        load(DATA_NR, Some(Label::X86_64)),
        jump(OP_JGE, X32_SYSCALL_BIT, To(Label::Unsupported), Next),
    ];
    program.extend(entries.iter().map(|e| jeq(e.x86_64, matched(e), Next)));
    program.push(jump(OP_JA, 0, To(Label::Allow), Next));

    program.push(load(DATA_NR, Some(Label::I386)));
    program.extend(
        entries
            .iter()
            .filter_map(|e| Some(jeq(e.i386?, matched(e), Next))),
    );
    if blocks_socketcall {
        program.push(jeq(I386_SOCKETCALL, To(Label::Socketcall), Next));
    }
    program.push(jump(OP_JA, 0, To(Label::Allow), Next));

    if uses_personality {
        let high = To(Label::PersonalityHigh);
        let deny = To(Label::Deny(EPERM));
        program.extend([
            load(DATA_ARG0_LOW, Some(Label::Personality)),
            jeq(PERSONALITY_QUERY, To(Label::Allow), Next),
            jeq(PER_LINUX, high, Next),
            jeq(ADDR_NO_RANDOMIZE, high, deny),
            load(DATA_ARG0_HIGH, Some(Label::PersonalityHigh)),
            jeq(0, To(Label::Allow), deny),
        ]);
    }

    // The kernel reads the family and the protocol as 32-bit integers, so only
    // the low words count.
    let deny_family = To(Label::Deny(EAFNOSUPPORT));
    if uses_socket {
        program.push(load(DATA_ARG0_LOW, Some(Label::Socket)));
        program.extend(ALLOWED_FAMILIES.map(|family| jeq(family, To(Label::Allow), Next)));
        program.push(jeq(AF_NETLINK, To(Label::SocketNetlink), deny_family));
        program.push(load(DATA_ARG2_LOW, Some(Label::SocketNetlink)));
        let [first, last] = ALLOWED_NETLINK_PROTOCOLS;
        program.push(jeq(first, To(Label::Allow), Next));
        program.push(jeq(
            last,
            To(Label::Allow),
            To(Label::Deny(EPROTONOSUPPORT)),
        ));
    }
    if blocks_socketcall {
        program.push(load(DATA_ARG0_LOW, Some(Label::Socketcall)));
        program.push(jeq(SOCKETCALL_SYS_SOCKET, deny_family, To(Label::Allow)));
    }

    let deny = |errno: u32| {
        let action = match mode {
            Mode::Enforce => RET_ERRNO | errno,
            Mode::Audit => RET_LOG,
        };
        ret(action, Label::Deny(errno))
    };
    program.push(deny(ENOSYS));
    if uses_eperm {
        program.push(deny(EPERM));
    }
    if uses_socket {
        program.push(deny(EAFNOSUPPORT));
        program.push(deny(EPROTONOSUPPORT));
    }
    // Audit mode never opens an unknown ABI.
    program.push(ret(RET_ERRNO | ENOSYS, Label::Unsupported));
    program.push(ret(RET_ALLOW, Label::Allow));

    assemble(&program)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The table against the kernel headers of the host, when it has them.
    #[test]
    fn numbers_match_the_kernel_headers() {
        let numbers = |file: &str| -> Option<std::collections::HashMap<String, u32>> {
            let text = std::fs::read_to_string(file).ok()?;
            Some(
                text.lines()
                    .filter_map(|line| line.strip_prefix("#define __NR_"))
                    .filter_map(|line| line.split_once(' '))
                    .filter_map(|(name, number)| {
                        Some((name.to_string(), number.trim().parse().ok()?))
                    })
                    .collect(),
            )
        };
        let (Some(x86_64), Some(i386)) = (
            numbers("/usr/include/asm/unistd_64.h"),
            numbers("/usr/include/asm/unistd_32.h"),
        ) else {
            eprintln!("skipped: no kernel headers");
            return;
        };
        for entry in BLOCKED {
            // older headers do not know the newest calls
            if let Some(number) = x86_64.get(entry.name) {
                assert_eq!(*number, entry.x86_64, "x86_64 {}", entry.name);
            }
            if let Some(number) = i386.get(entry.name) {
                assert_eq!(Some(*number), entry.i386, "i386 {}", entry.name);
            }
        }
    }

    #[test]
    fn levels_are_cumulative() {
        let [low, medium, high] = Level::ALL.map(blocked_names);
        assert!(low.iter().all(|name| medium.contains(name)));
        assert!(medium.iter().all(|name| high.contains(name)));
        assert!(low.len() < medium.len() && medium.len() < high.len());
    }
}
