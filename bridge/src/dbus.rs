// Minimal D-Bus client (system bus, little-endian, no deps) -- just enough to be a
// *registered* client of the Vaillant eBUS router: the router only delivers responses
// (router_to_client.send_outbound_response) to clients that called
// client_registration.subscribe(241) and answer its method calls. We poll a fixed list of
// read requests; the responses are decoded by the main loop, which already sniffs every
// router reply via busctl monitor.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

const ROUTER: &str = "de.vaillant.ebus_router";
const C2R: &str = "de.vaillant.havai_os.ebus_router.client_to_router";
const REG: &str = "de.vaillant.havai_os.ebus_router.client_registration";

#[derive(Debug, Clone, PartialEq)]
pub enum V { Y(u8), B(bool), U(u32), T(u64), S(String), A(Vec<V>), St(Vec<V>) }

fn pad(v: &mut Vec<u8>, a: usize) { while v.len() % a != 0 { v.push(0); } }
fn put_s(v: &mut Vec<u8>, s: &str) { pad(v, 4); v.extend_from_slice(&(s.len() as u32).to_le_bytes()); v.extend_from_slice(s.as_bytes()); v.push(0); }
fn put_g(v: &mut Vec<u8>, s: &str) { v.push(s.len() as u8); v.extend_from_slice(s.as_bytes()); v.push(0); }

// header field: code, type char, value
enum F<'a> { S(u8, char, &'a str), U(u8, u32) }

fn message(typ: u8, serial: u32, fields: &[F], sig: &str, body: &[u8]) -> Vec<u8> {
    let mut m = vec![b'l', typ, 0, 1];
    m.extend_from_slice(&(body.len() as u32).to_le_bytes());
    m.extend_from_slice(&serial.to_le_bytes());
    // field structs are 8-aligned relative to the message start (the array starts at 16)
    let mut f = Vec::new();
    let put = |f: &mut Vec<u8>, x: &F| {
        pad(f, 8);
        match x {
            F::S(c, t, s) => { f.push(*c); put_g(f, &t.to_string()); if *t == 'g' { put_g(f, s) } else { put_s(f, s) } }
            F::U(c, u) => { f.push(*c); put_g(f, "u"); pad(f, 4); f.extend_from_slice(&u.to_le_bytes()); }
        }
    };
    for x in fields { put(&mut f, x); }
    if !sig.is_empty() { put(&mut f, &F::S(8, 'g', sig)); }
    m.extend_from_slice(&(f.len() as u32).to_le_bytes());
    m.extend_from_slice(&f);
    pad(&mut m, 8);
    m.extend_from_slice(body);
    m
}

fn align_of(c: u8) -> usize { match c { b'y' | b'g' | b'v' => 1, b't' | b'(' | b'x' | b'd' => 8, _ => 4 } }
fn type_len(sig: &[u8], i: usize) -> usize {
    match sig[i] {
        b'a' => 1 + type_len(sig, i + 1),
        b'(' => { let mut j = i + 1; while sig[j] != b')' { j += type_len(sig, j); } j + 1 - i }
        _ => 1,
    }
}

fn parse(sig: &[u8], i: usize, d: &[u8], p: &mut usize) -> Option<V> {
    let al = align_of(sig[i]);
    *p = (*p + al - 1) / al * al;
    let rd = |p: &mut usize, n: usize| -> Option<&[u8]> { let s = d.get(*p..*p + n)?; *p += n; Some(s) };
    Some(match sig[i] {
        b'y' => V::Y(rd(p, 1)?[0]),
        b'b' => V::B(u32::from_le_bytes(rd(p, 4)?.try_into().ok()?) != 0),
        b'u' => V::U(u32::from_le_bytes(rd(p, 4)?.try_into().ok()?)),
        b't' => V::T(u64::from_le_bytes(rd(p, 8)?.try_into().ok()?)),
        b's' | b'o' => { let n = u32::from_le_bytes(rd(p, 4)?.try_into().ok()?) as usize; let s = String::from_utf8_lossy(rd(p, n)?).into(); *p += 1; V::S(s) }
        b'g' => { let n = rd(p, 1)?[0] as usize; let s = String::from_utf8_lossy(rd(p, n)?).into(); *p += 1; V::S(s) }
        b'a' => {
            let n = u32::from_le_bytes(rd(p, 4)?.try_into().ok()?) as usize;
            let ea = align_of(sig[i + 1]); *p = (*p + ea - 1) / ea * ea;
            let end = *p + n; let mut out = Vec::new();
            while *p < end { out.push(parse(sig, i + 1, d, p)?); }
            V::A(out)
        }
        b'(' => {
            let mut j = i + 1; let mut out = Vec::new();
            while sig[j] != b')' { out.push(parse(sig, j, d, p)?); j += type_len(sig, j); }
            V::St(out)
        }
        _ => return None,
    })
}

pub fn parse_body(sig: &str, d: &[u8]) -> Option<Vec<V>> {
    let s = sig.as_bytes(); let (mut i, mut p, mut out) = (0, 0, Vec::new());
    while i < s.len() { out.push(parse(s, i, d, &mut p)?); i += type_len(s, i); }
    Some(out)
}

pub struct Msg { pub typ: u8, pub serial: u32, pub member: String, pub sender: String, pub sig: String, pub body: Vec<u8> }

// Split one complete message off the front of buf.
pub fn take_msg(buf: &mut Vec<u8>) -> Option<Msg> {
    if buf.len() < 16 { return None; }
    let blen = u32::from_le_bytes(buf[4..8].try_into().ok()?) as usize;
    let flen = u32::from_le_bytes(buf[12..16].try_into().ok()?) as usize;
    let hlen = (16 + flen + 7) / 8 * 8;
    if buf.len() < hlen + blen { return None; }
    let raw: Vec<u8> = buf.drain(..hlen + blen).collect();
    let mut m = Msg { typ: raw[1], serial: u32::from_le_bytes(raw[8..12].try_into().ok()?), member: String::new(), sender: String::new(), sig: String::new(), body: raw[hlen..].to_vec() };
    let fields = &raw[..16 + flen];
    let mut p = 16;
    while p < fields.len() {
        p = (p + 7) / 8 * 8;
        let code = fields[p]; p += 1;
        let tl = fields[p] as usize; let t = fields[p + 1]; p += 2 + tl;
        let v = parse(&[t], 0, fields, &mut p)?;
        if let V::S(s) = v { match code { 3 => m.member = s, 7 => m.sender = s, 8 => m.sig = s, _ => {} } }
    }
    Some(m)
}

pub struct Bus { s: UnixStream, serial: u32, buf: Vec<u8> }

impl Bus {
    pub fn connect() -> std::io::Result<Bus> {
        let mut s = UnixStream::connect("/run/dbus/system_bus_socket")?;
        let uid = std::fs::read_to_string("/proc/self/status").ok()
            .and_then(|t| t.lines().find(|l| l.starts_with("Uid:")).and_then(|l| l.split_whitespace().nth(1).map(String::from)))
            .unwrap_or_else(|| "0".into());
        let hex: String = uid.bytes().map(|b| format!("{:02x}", b)).collect();
        s.write_all(format!("\0AUTH EXTERNAL {}\r\n", hex).as_bytes())?;
        let mut line = [0u8; 256]; let n = s.read(&mut line)?;
        if !line[..n].starts_with(b"OK") { return Err(std::io::Error::new(std::io::ErrorKind::Other, "dbus auth refused")); }
        s.write_all(b"BEGIN\r\n")?;
        let mut b = Bus { s, serial: 0, buf: Vec::new() };
        b.call("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "Hello", "", &[])?;
        b.call(ROUTER, "/", REG, "subscribe", "y", &[241])?;
        Ok(b)
    }
    fn call(&mut self, dest: &str, path: &str, iface: &str, member: &str, sig: &str, body: &[u8]) -> std::io::Result<()> {
        self.serial += 1;
        let m = message(1, self.serial, &[F::S(1, 'o', path), F::S(2, 's', iface), F::S(3, 's', member), F::S(6, 's', dest)], sig, body);
        self.s.write_all(&m)
    }
    // eBUS read/write request through the router (it arbitrates the bus).
    pub fn request(&mut self, zz: u8, pb: u8, sb: u8, data: &[u8]) -> std::io::Result<()> {
        let mut b = vec![241, zz, pb, sb, data.len() as u8];
        pad(&mut b, 4); b.extend_from_slice(&(data.len() as u32).to_le_bytes()); b.extend_from_slice(data);
        pad(&mut b, 4); b.extend_from_slice(&0u32.to_le_bytes()); // b: false
        self.call(ROUTER, "/", C2R, "send_outbound_request", "yyyyyayb", &b)
    }
    // Read for up to `wait`, answering every method call the router makes on us.
    pub fn pump(&mut self, wait: Duration) -> std::io::Result<()> {
        let until = Instant::now() + wait;
        loop {
            while let Some(m) = take_msg(&mut self.buf) {
                if m.typ != 1 { continue; }
                self.serial += 1;
                let reply = if m.member == "send_inbound_request" {
                    // we are not an eBUS slave: refuse, the router answers for us
                    message(3, self.serial, &[F::S(4, 's', "org.freedesktop.DBus.Error.NotSupported"), F::U(5, m.serial), F::S(6, 's', &m.sender)], "", &[])
                } else {
                    message(2, self.serial, &[F::U(5, m.serial), F::S(6, 's', &m.sender)], "", &[])
                };
                self.s.write_all(&reply)?;
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() { return Ok(()); }
            self.s.set_read_timeout(Some(left.max(Duration::from_millis(10))))?;
            let mut chunk = [0u8; 4096];
            match self.s.read(&mut chunk) {
                Ok(0) => return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "dbus closed")),
                Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => return Ok(()),
                Err(e) => return Err(e),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn roundtrip_response_signature() {
        // body of router_to_client.send_outbound_response "yyyyya(y)ya(y)yt"
        let mut b = vec![241, 0x15, 0xb5, 0x16, 2];
        pad(&mut b, 4); b.extend_from_slice(&2u32.to_le_bytes()); pad(&mut b, 8);
        // two 1-byte structs, each 8-aligned
        b.push(0x10); pad(&mut b, 8); b.push(0x00);
        // array length counts from first element start: 8 + 1 = 9
        let lenpos = 8; b[lenpos..lenpos + 4].copy_from_slice(&9u32.to_le_bytes());
        b.push(1); // resp nn
        pad(&mut b, 4); let lp = b.len(); b.extend_from_slice(&0u32.to_le_bytes()); pad(&mut b, 8);
        let st = b.len(); b.push(0x7f); let n = (b.len() - st) as u32; b[lp..lp + 4].copy_from_slice(&n.to_le_bytes());
        b.push(0); pad(&mut b, 8); b.extend_from_slice(&42u64.to_le_bytes());
        let v = parse_body("yyyyya(y)ya(y)yt", &b).unwrap();
        assert_eq!(v[1], V::Y(0x15));
        assert_eq!(v[5], V::A(vec![V::St(vec![V::Y(0x10)]), V::St(vec![V::Y(0)])]));
        assert_eq!(v[7], V::A(vec![V::St(vec![V::Y(0x7f)])]));
        assert_eq!(v[9], V::T(42));
        // a full message we build parses back with header fields
        let mut buf = message(1, 7, &[F::S(1, 'o', "/"), F::S(3, 's', "send_outbound_response"), F::S(7, 's', ":1.3")], "yyyyya(y)ya(y)yt", &b);
        buf.extend_from_slice(&[1, 2, 3]); // start of a next message stays in buf
        let m = take_msg(&mut buf).unwrap();
        assert_eq!((m.typ, m.serial, m.member.as_str(), m.sender.as_str(), m.sig.as_str()), (1, 7, "send_outbound_response", ":1.3", "yyyyya(y)ya(y)yt"));
        assert_eq!(m.body, b);
        assert_eq!(buf, vec![1, 2, 3]);
    }
}
