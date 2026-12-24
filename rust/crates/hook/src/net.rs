//! 一次性 HTTP POST：把 stdin 载荷转发给本地桥 `POST /event`。
//!
//! 契约照搬 notify.mjs（main/bridge.ts 的消费端也按这个口径写死）：
//!   - 仅 127.0.0.1，800ms 总预算（连接 + 写 + 读各一段，超时即算投递失败）；
//!   - 不检查响应码、不解析响应体——投递成功与否只看「写出去 + 对端回话」；
//!   - 连接失败 / 超时一律返回 false，调用方只拿它决定 SessionStart 是否自启。
//!
//! 为什么手写 TcpStream 不引 http 库：请求是固定的一条 POST，`Connection: close`
//! 让「读到 EOF」成为响应结束的天然信号——省掉 keep-alive 语义和响应解析，
//! std 零依赖就够（风险表：crates.io 不稳时照样能构建）。
//!
//! **连接必须毫秒级失败**（本文件最绕的一段，踩坑记录）：
//! 桌宠没开是常态（用户退出了桌宠继续用 ZCode），此时每次 hook 都要连一个没人听的
//! 端口。Windows 对被拒连接的感知路径有三条坑（本机 2026-12-24 实测）：
//!   - 阻塞 `connect()`：~2.0s 才返回 ConnectionRefused（10061），RST 被推迟上报；
//!   - `connect_timeout()`：std 只 select writefds，Windows 把失败放 exceptfds——
//!     结果是等满超时拿到 TimedOut，跟「服务挂着不动」分不开；
//!   - Node（notify.mjs 旧链路）：ConnectEx + 异步完成端口，~7ms 拿到 ECONNREFUSED。
//!
//! 所以 Windows 下：① iphlpapi 查 TCP 监听表回答「有没有人在家」（没人听 0.1ms 返回
//! false，不碰 connect）；② 真要连时走 select(write|except) 非阻塞 connect
//! （ws2_32 最小 FFI）。非 Windows 保留线程 + 阻塞 connect 的兜底。

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

/// 与 notify.mjs 的 `TIMEOUT_MS` 一致；也是 ZCode hook timeoutMs（2500）内的安全预算。
pub const TIMEOUT: Duration = Duration::from_millis(800);

fn connect(addr: SocketAddr) -> Option<TcpStream> {
    #[cfg(windows)]
    {
        let s = win::connect_fast_fail(addr, TIMEOUT)?;
        s.set_write_timeout(Some(TIMEOUT)).ok()?;
        s.set_read_timeout(Some(TIMEOUT)).ok()?;
        Some(s)
    }
    #[cfg(not(windows))]
    {
        win::connect_threaded(addr, TIMEOUT)
    }
}

/// 发一条事件（含「没人听」预检）。不 panic：所有 IO 错误都折算成 `false`。
/// 预检查不到 TCP 表时按 connect 兜底——语义仍是 connect 说了算。
pub fn post_event(port: u16, body: &str) -> bool {
    #[cfg(windows)]
    if !win::has_listener(port) {
        return false;
    }
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let Some(mut stream) = connect(addr) else {
        return false;
    };
    if stream.set_write_timeout(Some(TIMEOUT)).is_err() || stream.set_read_timeout(Some(TIMEOUT)).is_err() {
        return false;
    }

    // Content-Length 照带（桥按它截取请求体）；Connection: close 让对端回完就断开，
    // 后面的「读到 EOF」才有确定的终止语义。
    let request = format!(
        "POST /event HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    if stream.write_all(request.as_bytes()).is_err() || stream.flush().is_err() {
        return false;
    }

    // 读到 EOF / 出错为止；见到 HTTP 状态行就算投递成功。
    // （notify.mjs 的 delivered=true 也是「响应结束」口径；桥在 413 / 静默 200
    //   时都会正常回包并断开，这里不区分状态码。）
    let mut got_status = false;
    let mut buf = [0u8; 512];
    loop {
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                if !got_status {
                    got_status = buf.starts_with(b"HTTP/");
                }
            }
        }
    }
    got_status
}

#[cfg(windows)]
mod win {
    //! Windows 最小 connect FFI：只做「非阻塞 connect + select(write|except)」。
    //! 写/读不碰 FFI——连接成功后 FromRawSocket 包回 std TcpStream。
    use std::net::{SocketAddr, TcpStream};
    use std::os::windows::io::FromRawSocket;
    use std::time::Duration;

    // ws2_32 最小面。**不能依赖 std 的懒初始化**：hook 里 raw socket() 往往是
    // 进程的第一个网络调用，std::net 还没触发 WSAStartup，直接报 10093
    // （WSANOTINITIALISED，本文件注释历史上写错过一次）。自己 startup，
    // 永不 cleanup——进程生命期与 std 共享引用计数，多调一次幂等无害。
    #[link(name = "ws2_32")]
    unsafe extern "system" {
        fn WSAStartup(version: u16, data: *mut WsaData) -> i32;
        fn socket(af: i32, ty: i32, protocol: i32) -> usize;
        fn ioctlsocket(s: usize, cmd: i32, argp: *mut u32) -> i32;
        fn connect(s: usize, addr: *const SockAddrIn, len: i32) -> i32;
        fn select(n: i32, r: *mut FdSet, w: *mut FdSet, e: *mut FdSet, t: *mut Timeval) -> i32;
        fn getsockopt(s: usize, level: i32, name: i32, val: *mut u32, len: *mut i32) -> i32;
        fn closesocket(s: usize) -> i32;
        fn WSAGetLastError() -> i32;
    }

    /// 只当「接收结构」用：字段布局对 ws2spi 的 WSADATA（x64 约 408 字节），内容不读。
    #[repr(C, align(8))]
    struct WsaData([u8; 416]);

    #[link(name = "iphlpapi")]
    unsafe extern "system" {
        fn GetExtendedTcpTable(
            table: *mut core::ffi::c_void,
            size: *mut i32,
            order: i32,
            family: u32,
            class: u32,
            reserved: u32,
        ) -> u32;
    }

    const TCP_TABLE_BASIC_LISTENER: u32 = 0;
    const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
    use std::net::Ipv4Addr;
    const LOCALHOST: Ipv4Addr = Ipv4Addr::LOCALHOST;

    /// 2.2 = MAKEWORD(2,2)。已初始化时返回已引用错误，照样继续用。
    fn ensure_winsock() {
        const VERSION_2_2: u16 = 0x0202;
        unsafe {
            let mut data = WsaData([0; 416]);
            let _ = WSAStartup(VERSION_2_2, &mut data);
        }
    }

    const AF_INET: i32 = 2;
    const SOCK_STREAM: i32 = 1;
    const FIONBIO: i32 = 0x8004_667Eu32 as i32;
    const SOL_SOCKET: i32 = 0xFFFF;
    const SO_ERROR: i32 = 0x1007;
    const WSAEWOULDBLOCK: i32 = 10035;
    const INVALID_SOCKET: usize = usize::MAX;

    #[repr(C)]
    struct SockAddrIn {
        family: u16,
        port: u16, // 大端
        addr: u32, // 大端
        zero: [u8; 8],
    }

    #[repr(C)]
    struct FdSet {
        count: u32,
        arr: [usize; 64],
    }

    #[repr(C)]
    struct Timeval {
        sec: i32, // Windows 的 long
        usec: i32,
    }

    fn fd_set(s: usize) -> FdSet {
        let mut arr = [0usize; 64];
        arr[0] = s;
        FdSet { count: 1, arr }
    }

    /// 空集（count=0）。不能拿 fd_set(0) 冒充——Windows 会把 socket 0 当真成员查，
    /// select 直接 WSAENOTSOCK（本文件又一处踩坑记录）。
    fn fd_set_empty() -> FdSet {
        FdSet { count: 0, arr: [0usize; 64] }
    }

    /// 127.0.0.1:port 上有没有监听者（iphlpapi TCP 表，netstat 同源）。
    ///
    /// 为什么不直接 connect：本机网络栈对「没人听的回环端口」吞 RST（2026-12-24 实测，
    /// select/SO_ERROR 轮询都等不到失败通知，只有 Node 的 ConnectEx 能拿到 10061），
    /// connect 只能等满 800ms。而 hook 真正要回答的问题就是「有没有人在家」——
    /// 查表 0.1ms 得到答案，连不连交给后面的真实投递。表查询失败一律返回 true
    /// （放行走 connect 兜底，宁可慢不可误判「没开门」）。
    pub fn has_listener(port: u16) -> bool {
        ensure_winsock();
        unsafe {
            let mut buf = vec![0u8; 16 * 1024];
            let mut size = (buf.len() as u32) as i32; // API 期望的其实是 u32，按指针宽传
            let mut rc = GetExtendedTcpTable(
                buf.as_mut_ptr() as *mut core::ffi::c_void,
                &mut size,
                1, // 按地址排序
                AF_INET as u32,
                TCP_TABLE_BASIC_LISTENER,
                0,
            );
            // 缓冲不够：按 API 报的尺寸扩一次（表不可能无限大，够用）
            if rc == ERROR_INSUFFICIENT_BUFFER {
                buf = vec![0u8; size as usize];
                rc = GetExtendedTcpTable(
                    buf.as_mut_ptr() as *mut core::ffi::c_void,
                    &mut size,
                    1,
                    AF_INET as u32,
                    TCP_TABLE_BASIC_LISTENER,
                    0,
                );
            }
            if rc != 0 {
                return true;
            }
            // MIB_TCPTABLE { dwNumEntries: u32, table: [MIB_TCPROW; N] }
            // MIB_TCPROW = { dwState, dwLocalAddr, dwLocalPort, dwRemoteAddr, dwRemotePort }（各 u32）
            let read_u32 = |off: usize| -> u32 {
                u32::from_ne_bytes(buf[off..off + 4].try_into().unwrap())
            };
            let entries = read_u32(0) as usize;
            for i in 0..entries {
                let row = 4 + i * 20;
                if row + 20 > buf.len() {
                    break;
                }
                let state = read_u32(row);
                let laddr = read_u32(row + 4);
                let lport = read_u32(row + 8);
                // 字段均为网络字节序：地址 ntohl、端口取低 16 位再 ntohs
                if state == 2 /* LISTEN */
                    && u32::from_be(laddr) == u32::from(LOCALHOST)
                    && u16::from_be((lport & 0xFFFF) as u16) == port
                {
                    return true;
                }
            }
            false
        }
    }

    /// 毫秒级感知「连接被拒 / 立即连通」；真正的挂死才等满 `budget`。
    /// 失败一律返回 None，成功返回已转回阻塞模式的 std 流。
    pub fn connect_fast_fail(addr: SocketAddr, budget: Duration) -> Option<TcpStream> {
        ensure_winsock();
        unsafe {
            let sock = socket(AF_INET, SOCK_STREAM, 0);
            if sock == INVALID_SOCKET || sock == 0 {
                return None;
            }
            let SocketAddr::V4(v4) = addr else {
                return None; // 桥只允许 IPv4 回环
            };
            let sa = SockAddrIn {
                family: AF_INET as u16,
                port: v4.port().to_be(),
                addr: u32::from(*v4.ip()).to_be(),
                zero: [0; 8],
            };
            // 非阻塞：connect 立刻返回 WSAEWOULDBLOCK（极快场景也可能直接 0）
            let mut mode: u32 = 1;
            if ioctlsocket(sock, FIONBIO, &mut mode) != 0 {
                closesocket(sock);
                return None;
            }
            let rc = connect(sock, &sa, size_of::<SockAddrIn>() as i32);
            if rc != 0 && WSAGetLastError() != WSAEWOULDBLOCK {
                closesocket(sock);
                return None; // 立刻失败（如参数错）
            }

            // 等待结果：可写 = 连上（SO_ERROR 须为 0），except = 被拒/失败
            let mut r = fd_set_empty();
            let mut w = fd_set(sock);
            let mut e = fd_set(sock);
            let mut tv = Timeval {
                sec: budget.as_secs() as i32,
                usec: budget.subsec_micros() as i32,
            };
            let n = select(0, &mut r, &mut w, &mut e, &mut tv);
            let connected = n > 0 && w.count == 1 && {
                let mut err: u32 = 0;
                let mut len = size_of::<u32>() as i32;
                getsockopt(sock, SOL_SOCKET, SO_ERROR, &mut err, &mut len) == 0 && err == 0
            };
            if !connected {
                closesocket(sock);
                return None;
            }
            // 转回阻塞模式，包成 std 流（所有权交给 TcpStream，超时由调用方统一设）
            let mut back: u32 = 0;
            ioctlsocket(sock, FIONBIO, &mut back);
            Some(TcpStream::from_raw_socket(sock as _))
        }
    }
}

#[cfg(not(windows))]
mod win {
    //! 非 Windows 兜底：线程 + 阻塞 connect + budget 封顶。
    //! Unix 上被拒本来就毫秒级返回（select 语义健全），这条兜底只为能编译。
    use std::net::{SocketAddr, TcpStream};
    use std::sync::mpsc;
    use std::time::Duration;

    pub fn connect_threaded(addr: SocketAddr, budget: Duration) -> Option<TcpStream> {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(TcpStream::connect(addr));
        });
        rx.recv_timeout(budget).ok()?.ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 死端口快速失败而不是等满超时() {
        // 端口 1 回环上无监听（本机实测被拒 ~7ms）；断言总耗时不逼近 TIMEOUT，
        // 钉住「桌宠没开时 hook 秒退」的链路契约。
        let t0 = std::time::Instant::now();
        assert!(!post_event(1, "{}"));
        assert!(
            t0.elapsed() < Duration::from_millis(500),
            "实际 {:?}（应快速被拒）",
            t0.elapsed()
        );
    }
}
