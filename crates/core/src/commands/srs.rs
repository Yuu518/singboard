use flate2::read::ZlibDecoder;
use serde::Serialize;
use std::collections::HashSet;
use std::io::{self, Cursor, Read};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};

static PROVIDER_REVISION: AtomicU64 = AtomicU64::new(0);

pub fn provider_revision() -> u64 {
    PROVIDER_REVISION.load(Ordering::Acquire)
}

pub(crate) fn provider_updated() {
    crate::root::fs::invalidate_shared();
    PROVIDER_REVISION.fetch_add(1, Ordering::Release);
}

const MAX_SRS_DECOMPRESSED: u64 = 128 * 1024 * 1024;
const MAX_SRS_LIST_LEN: usize = 2_000_000;
const MAX_SRS_BYTES: usize = 64 * 1024 * 1024;
const MAX_SRS_ENUM_ENTRIES: usize = 2_000_000;
const MAX_SRS_ENUM_DEPTH: usize = 512;
const MAX_ADGUARD_STEPS: usize = 65_536;
const META_PAGE_FLAG: u16 = 0x04;

// ---- low-level readers ----

fn read_u8<R: Read>(r: &mut R) -> io::Result<u8> {
    let mut buf = [0u8; 1];
    r.read_exact(&mut buf)?;
    Ok(buf[0])
}

fn read_u64_be<R: Read>(r: &mut R) -> io::Result<u64> {
    let mut buf = [0u8; 8];
    r.read_exact(&mut buf)?;
    Ok(u64::from_be_bytes(buf))
}

fn read_uvarint<R: Read>(r: &mut R) -> io::Result<u64> {
    let mut x = 0u64;
    let mut shift = 0u32;
    loop {
        let b = read_u8(r)?;
        x |= ((b & 0x7F) as u64) << shift;
        if b & 0x80 == 0 {
            return Ok(x);
        }
        shift += 7;
        if shift >= 64 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "uvarint overflow",
            ));
        }
    }
}

fn checked_len(n: u64, limit: usize) -> io::Result<usize> {
    usize::try_from(n)
        .ok()
        .filter(|&v| v <= limit)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "SRS length exceeds limit"))
}

fn skip_exact<R: Read>(r: &mut R, n: usize) -> io::Result<()> {
    if n > MAX_SRS_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "SRS skip exceeds limit",
        ));
    }
    let mut remaining = n;
    let mut buf = [0u8; 4096];
    while remaining > 0 {
        let take = remaining.min(buf.len());
        r.read_exact(&mut buf[..take])?;
        remaining -= take;
    }
    Ok(())
}

// ---- string list ----

fn read_string_list<R: Read>(r: &mut R) -> io::Result<Vec<String>> {
    let count = checked_len(read_uvarint(r)?, MAX_SRS_LIST_LEN)?;
    let mut v = Vec::with_capacity(count.min(4096));
    for _ in 0..count {
        let len = checked_len(read_uvarint(r)?, MAX_SRS_BYTES)?;
        let mut buf = vec![0u8; len];
        r.read_exact(&mut buf)?;
        v.push(String::from_utf8_lossy(&buf).into_owned());
    }
    Ok(v)
}

fn skip_string_list<R: Read>(r: &mut R) -> io::Result<()> {
    let count = checked_len(read_uvarint(r)?, MAX_SRS_LIST_LEN)?;
    for _ in 0..count {
        let len = checked_len(read_uvarint(r)?, MAX_SRS_BYTES)?;
        skip_exact(r, len)?;
    }
    Ok(())
}

fn skip_u16_list<R: Read>(r: &mut R) -> io::Result<()> {
    let count = checked_len(read_uvarint(r)?, MAX_SRS_LIST_LEN)?;
    let bytes = count
        .checked_mul(2)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "SRS length overflow"))?;
    skip_exact(r, bytes)
}

fn skip_u8_list<R: Read>(r: &mut R) -> io::Result<()> {
    let count = checked_len(read_uvarint(r)?, MAX_SRS_BYTES)?;
    skip_exact(r, count)
}

// ---- succinct trie (LOUDS) ----
// Ported from github.com/sagernet/sing/common/domain/set.go and matcher.go

fn get_bit(bm: &[u64], i: usize) -> bool {
    let w = i >> 6;
    w < bm.len() && bm[w] & (1u64 << (i & 63)) != 0
}

fn count_zeros(bm: &[u64], i: usize) -> usize {
    let full_words = i >> 6;
    let rem = i & 63;
    let mut ones = 0usize;
    for wi in 0..full_words.min(bm.len()) {
        ones += bm[wi].count_ones() as usize;
    }
    if rem > 0 && full_words < bm.len() {
        ones += (bm[full_words] & ((1u64 << rem) - 1)).count_ones() as usize;
    }
    i - ones
}

fn select_ith_one(bm: &[u64], target: usize) -> usize {
    let mut remaining = target;
    for (wi, &word) in bm.iter().enumerate() {
        let ones = word.count_ones() as usize;
        if ones > remaining {
            let mut w = word;
            for _ in 0..remaining {
                w &= w - 1; // clear lowest set bit
            }
            return wi * 64 + w.trailing_zeros() as usize;
        }
        remaining -= ones;
    }
    bm.len() * 64
}

fn read_u64_slice<R: Read>(r: &mut R) -> io::Result<Vec<u64>> {
    let count = checked_len(read_uvarint(r)?, MAX_SRS_BYTES / 8)?;
    let mut v = Vec::with_capacity(count.min(4096));
    for _ in 0..count {
        v.push(read_u64_be(r)?);
    }
    Ok(v)
}

fn read_byte_slice<R: Read>(r: &mut R) -> io::Result<Vec<u8>> {
    let count = checked_len(read_uvarint(r)?, MAX_SRS_BYTES)?;
    let mut buf = vec![0u8; count];
    r.read_exact(&mut buf)?;
    Ok(buf)
}

struct SuccinctSet {
    leaves: Vec<u64>,
    label_bitmap: Vec<u64>,
    labels: Vec<u8>,
}

impl SuccinctSet {
    fn read<R: Read>(r: &mut R) -> io::Result<Self> {
        let _ver = read_u8(r)?; // always 0
        let leaves = read_u64_slice(r)?;
        let label_bitmap = read_u64_slice(r)?;
        let labels = read_byte_slice(r)?;
        Ok(SuccinctSet {
            leaves,
            label_bitmap,
            labels,
        })
    }

    /// Match a domain against the trie.
    /// Domains are stored reversed. Special labels:
    ///   '\r' (0x0D) = PREFIX_LABEL: any suffix matches
    ///   '\n' (0x0A) = ROOT_LABEL:   root domain suffix matches
    fn match_domain(&self, domain: &str) -> bool {
        const PREFIX: u8 = b'\r';
        const ROOT: u8 = b'\n';

        let key: Vec<u8> = domain.bytes().rev().collect();
        let mut node_id = 0usize;
        let mut bm_idx = 0usize;

        for &ch in &key {
            loop {
                if get_bit(&self.label_bitmap, bm_idx) {
                    return false;
                }
                let Some(li) = bm_idx.checked_sub(node_id) else {
                    return false;
                };
                if li >= self.labels.len() {
                    return false;
                }
                let lbl = self.labels[li];
                if lbl == PREFIX {
                    return true;
                }
                if lbl == ROOT {
                    let child = count_zeros(&self.label_bitmap, bm_idx + 1);
                    if ch == b'.' && get_bit(&self.leaves, child) {
                        return true;
                    }
                }
                if lbl == ch {
                    break;
                }
                bm_idx += 1;
            }
            node_id = count_zeros(&self.label_bitmap, bm_idx + 1);
            // node_id >= 1 here since bm[bm_idx] was 0
            let next_bm = select_ith_one(&self.label_bitmap, node_id - 1) + 1;
            if next_bm <= bm_idx {
                return false;
            }
            bm_idx = next_bm;
        }

        if get_bit(&self.leaves, node_id) {
            return true;
        }
        loop {
            if get_bit(&self.label_bitmap, bm_idx) {
                return false;
            }
            let Some(li) = bm_idx.checked_sub(node_id) else {
                return false;
            };
            if li >= self.labels.len() {
                return false;
            }
            let lbl = self.labels[li];
            if lbl == PREFIX || lbl == ROOT {
                return true;
            }
            bm_idx += 1;
        }
    }
}

struct AdGuardMatcher {
    set: SuccinctSet,
}

impl AdGuardMatcher {
    const PREFIX: u8 = b'\r';
    const ROOT: u8 = b'\n';
    const ANY: u8 = b'*';
    const SUFFIX: u8 = b'\x08';
    const MAX_DEPTH: usize = 100;

    fn read<R: Read>(r: &mut R) -> io::Result<Self> {
        Ok(Self {
            set: SuccinctSet::read(r)?,
        })
    }

    fn match_domain(&self, domain: &str) -> bool {
        let mut key = domain.bytes().rev().collect::<Vec<u8>>();
        let mut steps = 0usize;
        let mut failed = HashSet::new();
        if self.has(&key, 0, 0, 0, &mut steps, &mut failed) {
            return true;
        }
        loop {
            let mut with_suffix = Vec::with_capacity(1 + key.len());
            with_suffix.push(Self::SUFFIX);
            with_suffix.extend_from_slice(&key);
            steps = 0;
            failed.clear();
            if self.has(&with_suffix, 0, 0, 0, &mut steps, &mut failed) {
                return true;
            }
            if let Some(idx) = key.iter().position(|&b| b == b'.') {
                key = key[idx + 1..].to_vec();
            } else {
                return false;
            }
        }
    }

    fn has(
        &self,
        key: &[u8],
        mut node_id: usize,
        mut bm_idx: usize,
        depth: usize,
        steps: &mut usize,
        failed: &mut HashSet<(usize, usize, usize)>,
    ) -> bool {
        if depth > Self::MAX_DEPTH || *steps >= MAX_ADGUARD_STEPS {
            return false;
        }
        let state = (node_id, bm_idx, key.len());
        if failed.contains(&state) {
            return false;
        }
        *steps += 1;

        for i in 0..key.len() {
            let ch = key[i];
            loop {
                if get_bit(&self.set.label_bitmap, bm_idx) {
                    failed.insert(state);
                    return false;
                }
                let Some(li) = bm_idx.checked_sub(node_id) else {
                    failed.insert(state);
                    return false;
                };
                if li >= self.set.labels.len() {
                    failed.insert(state);
                    return false;
                }
                let lbl = self.set.labels[li];
                if lbl == Self::PREFIX {
                    return true;
                }
                if lbl == Self::ROOT {
                    let child = count_zeros(&self.set.label_bitmap, bm_idx + 1);
                    if ch == b'.' && get_bit(&self.set.leaves, child) {
                        return true;
                    }
                }
                if lbl == ch {
                    break;
                }
                if lbl == Self::ANY || lbl == Self::SUFFIX {
                    let next_node = count_zeros(&self.set.label_bitmap, bm_idx + 1);
                    let next_bm =
                        select_ith_one(&self.set.label_bitmap, next_node.saturating_sub(1)) + 1;
                    if next_bm > bm_idx {
                        if self.has(&key[i..], next_node, next_bm, depth + 1, steps, failed) {
                            return true;
                        }
                        for j in (i + 1)..=key.len() {
                            if self.has(&key[j..], next_node, next_bm, depth + 1, steps, failed) {
                                return true;
                            }
                        }
                    }
                }
                bm_idx += 1;
            }
            node_id = count_zeros(&self.set.label_bitmap, bm_idx + 1);
            let next_bm = select_ith_one(&self.set.label_bitmap, node_id.saturating_sub(1)) + 1;
            if next_bm <= bm_idx {
                failed.insert(state);
                return false;
            }
            bm_idx = next_bm;
        }

        if get_bit(&self.set.leaves, node_id) {
            return true;
        }
        loop {
            if get_bit(&self.set.label_bitmap, bm_idx) {
                failed.insert(state);
                return false;
            }
            let Some(li) = bm_idx.checked_sub(node_id) else {
                failed.insert(state);
                return false;
            };
            if li >= self.set.labels.len() {
                failed.insert(state);
                return false;
            }
            let lbl = self.set.labels[li];
            if lbl == Self::PREFIX || lbl == Self::ROOT || lbl == Self::SUFFIX {
                return true;
            }
            if lbl == Self::ANY {
                let next_node = count_zeros(&self.set.label_bitmap, bm_idx + 1);
                let next_bm =
                    select_ith_one(&self.set.label_bitmap, next_node.saturating_sub(1)) + 1;
                if next_bm <= bm_idx {
                    failed.insert(state);
                    return false;
                }
                let matched = self.has(&[], next_node, next_bm, depth + 1, steps, failed);
                if !matched {
                    failed.insert(state);
                }
                return matched;
            }
            bm_idx += 1;
        }
    }
}

// ---- IP set ----
// Format (ip_set.go): version(u8=1) + count(u64 BE) + [uvarint+bytes, uvarint+bytes]*

struct IpSet {
    ranges_v4: Vec<(u32, u32)>,
    ranges_v6: Vec<(u128, u128)>,
}

fn read_ip_set<R: Read>(r: &mut R) -> io::Result<IpSet> {
    let _ver = read_u8(r)?;
    let count = checked_len(read_u64_be(r)?, MAX_SRS_LIST_LEN)?;
    let mut v4 = Vec::new();
    let mut v6 = Vec::new();
    for _ in 0..count {
        let fl = checked_len(read_uvarint(r)?, 16)?;
        let mut from = vec![0u8; fl];
        r.read_exact(&mut from)?;
        let tl = checked_len(read_uvarint(r)?, 16)?;
        let mut to = vec![0u8; tl];
        r.read_exact(&mut to)?;
        match (fl, tl) {
            (4, 4) => v4.push((
                u32::from_be_bytes([from[0], from[1], from[2], from[3]]),
                u32::from_be_bytes([to[0], to[1], to[2], to[3]]),
            )),
            (16, 16) => {
                let mut fa = [0u8; 16];
                let mut ta = [0u8; 16];
                fa.copy_from_slice(&from);
                ta.copy_from_slice(&to);
                v6.push((u128::from_be_bytes(fa), u128::from_be_bytes(ta)));
            }
            _ => {}
        }
    }
    Ok(IpSet {
        ranges_v4: v4,
        ranges_v6: v6,
    })
}

fn skip_ip_set<R: Read>(r: &mut R) -> io::Result<()> {
    read_u8(r)?;
    let count = read_u64_be(r)? as usize;
    for _ in 0..count {
        let fl = read_uvarint(r)? as usize;
        skip_exact(r, fl)?;
        let tl = read_uvarint(r)? as usize;
        skip_exact(r, tl)?;
    }
    Ok(())
}

impl IpSet {
    fn contains(&self, ip: &IpAddr) -> bool {
        match ip {
            IpAddr::V4(v4) => {
                let n = u32::from_be_bytes(v4.octets());
                self.ranges_v4.iter().any(|&(f, t)| n >= f && n <= t)
            }
            IpAddr::V6(v6) => {
                let n = u128::from_be_bytes(v6.octets());
                self.ranges_v6.iter().any(|&(f, t)| n >= f && n <= t)
            }
        }
    }

    /// True when `[from, to]` shares at least one address with the set.
    fn overlaps(&self, from: &IpAddr, to: &IpAddr) -> bool {
        match (from, to) {
            (IpAddr::V4(a), IpAddr::V4(b)) => {
                let lo = u32::from_be_bytes(a.octets());
                let hi = u32::from_be_bytes(b.octets());
                self.ranges_v4.iter().any(|&(f, t)| lo <= t && hi >= f)
            }
            (IpAddr::V6(a), IpAddr::V6(b)) => {
                let lo = u128::from_be_bytes(a.octets());
                let hi = u128::from_be_bytes(b.octets());
                self.ranges_v6.iter().any(|&(f, t)| lo <= t && hi >= f)
            }
            _ => false,
        }
    }

    fn matches(&self, query: &Query) -> bool {
        match query {
            Query::Ip(ip) => self.contains(ip),
            Query::IpRange(from, to) => self.overlaps(from, to),
            Query::Domain(_) => false,
        }
    }
}

// ---- rule item type constants ----

const ITEM_QUERY_TYPE: u8 = 0x00;
const ITEM_NETWORK: u8 = 0x01;
const ITEM_DOMAIN: u8 = 0x02;
const ITEM_DOMAIN_KEYWORD: u8 = 0x03;
const ITEM_DOMAIN_REGEX: u8 = 0x04;
const ITEM_SOURCE_IP_CIDR: u8 = 0x05;
const ITEM_IP_CIDR: u8 = 0x06;
const ITEM_SOURCE_PORT: u8 = 0x07;
const ITEM_SOURCE_PORT_RANGE: u8 = 0x08;
const ITEM_PORT: u8 = 0x09;
const ITEM_PORT_RANGE: u8 = 0x0A;
const ITEM_PROCESS_NAME: u8 = 0x0B;
const ITEM_PROCESS_PATH: u8 = 0x0C;
const ITEM_PACKAGE_NAME: u8 = 0x0D;
const ITEM_WIFI_SSID: u8 = 0x0E;
const ITEM_WIFI_BSSID: u8 = 0x0F;
const ITEM_ADGUARD_DOMAIN: u8 = 0x10;
const ITEM_PROCESS_PATH_REGEX: u8 = 0x11;
const ITEM_NETWORK_TYPE: u8 = 0x12;
const ITEM_NETWORK_IS_EXPENSIVE: u8 = 0x13;
const ITEM_NETWORK_IS_CONSTRAINED: u8 = 0x14;
const ITEM_NETWORK_INTERFACE_ADDRESS: u8 = 0x15;
const ITEM_DEFAULT_INTERFACE_ADDRESS: u8 = 0x16;
const ITEM_PACKAGE_NAME_REGEX: u8 = 0x17;
const ITEM_FINAL: u8 = 0xFF;

// ---- query ----

pub(crate) enum Query {
    Domain(String),
    Ip(IpAddr),
    /// Inclusive address range, both bounds of the same family.
    IpRange(IpAddr, IpAddr),
}

fn prefix_range_v4(addr: Ipv4Addr, prefix: u32) -> (IpAddr, IpAddr) {
    let n = u32::from_be_bytes(addr.octets());
    let mask = if prefix == 0 {
        0
    } else {
        u32::MAX << (32 - prefix)
    };
    let network = n & mask;
    (
        IpAddr::V4(Ipv4Addr::from(network)),
        IpAddr::V4(Ipv4Addr::from(network | !mask)),
    )
}

fn prefix_range_v6(addr: Ipv6Addr, prefix: u32) -> (IpAddr, IpAddr) {
    let n = u128::from_be_bytes(addr.octets());
    let mask = if prefix == 0 {
        0
    } else {
        u128::MAX << (128 - prefix)
    };
    let network = n & mask;
    (
        IpAddr::V6(Ipv6Addr::from(network)),
        IpAddr::V6(Ipv6Addr::from(network | !mask)),
    )
}

/// Parse `1.0.1.240/29` or `240e:e1:a800::/36` into its address range.
pub(crate) fn parse_cidr(s: &str) -> Option<(IpAddr, IpAddr)> {
    let (addr_str, prefix_str) = s.split_once('/')?;
    let prefix: u32 = prefix_str.trim().parse().ok()?;
    match IpAddr::from_str(addr_str.trim()).ok()? {
        IpAddr::V4(v4) if prefix <= 32 => Some(prefix_range_v4(v4, prefix)),
        IpAddr::V6(v6) if prefix <= 128 => Some(prefix_range_v6(v6, prefix)),
        _ => None,
    }
}

/// Parse a truncated address as the prefix it implies:
/// `1.0.1` -> `1.0.1.0/24`, `240e:e1:a800` -> `240e:e1:a800::/48`.
fn parse_partial_ip(s: &str) -> Option<(IpAddr, IpAddr)> {
    if s.contains(':') {
        let body = s.strip_suffix(':').unwrap_or(s);
        if body.contains("::") {
            return None;
        }
        let groups: Vec<&str> = body.split(':').collect();
        if groups.len() < 2 || groups.len() >= 8 {
            return None;
        }
        let mut segments = [0u16; 8];
        for (i, g) in groups.iter().enumerate() {
            if g.is_empty() || g.len() > 4 || !g.chars().all(|c| c.is_ascii_hexdigit()) {
                return None;
            }
            segments[i] = u16::from_str_radix(g, 16).ok()?;
        }
        let addr = Ipv6Addr::from(segments);
        Some(prefix_range_v6(addr, groups.len() as u32 * 16))
    } else {
        let parts: Vec<&str> = s.split('.').collect();
        if parts.len() < 2 || parts.len() >= 4 {
            return None;
        }
        let mut octets = [0u8; 4];
        for (i, p) in parts.iter().enumerate() {
            if p.is_empty() || p.len() > 3 || !p.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            octets[i] = p.parse().ok()?;
        }
        let addr = Ipv4Addr::from(octets);
        Some(prefix_range_v4(addr, parts.len() as u32 * 8))
    }
}

pub(crate) fn parse_query(q: &str) -> Query {
    let q = q.trim();
    if let Ok(ip) = IpAddr::from_str(q) {
        return Query::Ip(ip);
    }
    if let Some((from, to)) = parse_cidr(q).or_else(|| parse_partial_ip(q)) {
        return Query::IpRange(from, to);
    }
    Query::Domain(q.to_lowercase())
}

pub fn domain_regex_matches(pattern: &str, domain: &str) -> Result<bool, String> {
    let mut translated = String::new();
    let pattern = if pattern.contains(r"\Q") {
        let mut chars = pattern.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch != '\\' {
                translated.push(ch);
            } else if chars.next_if_eq(&'Q').is_some() {
                let mut literal = String::new();
                while let Some(c) = chars.next() {
                    if c == '\\' && chars.next_if_eq(&'E').is_some() {
                        break;
                    }
                    literal.push(c);
                }
                translated.push_str(&regex::escape(&literal));
            } else {
                translated.push(ch);
                translated.extend(chars.next());
            }
        }
        &translated
    } else {
        pattern
    };
    regex::Regex::new(pattern)
        .map(|regex| regex.is_match(domain))
        .map_err(|error| format!("域名正则无效：{error}"))
}

pub(super) fn match_patterns(patterns: &[String], domain: &str) -> Result<bool, String> {
    let mut result = Ok(false);
    for pattern in patterns {
        match domain_regex_matches(pattern, domain) {
            Ok(true) => return Ok(true),
            Err(error) => result = Err(error),
            Ok(false) => {}
        }
    }
    result
}

// ---- rule matching ----

#[derive(Clone, Copy, Debug, Default)]
pub struct ProviderMatch {
    pub matched: bool,
    pub mergeable: bool,
    pub depends_on_cidr: bool,
}

pub(super) struct RuleMatch {
    pub(super) matched: Result<Option<bool>, String>,
    pub(super) depends_on_cidr: bool,
    pub(super) mergeable: bool,
}

impl RuleMatch {
    pub(super) fn provider(self) -> Result<ProviderMatch, String> {
        Ok(ProviderMatch {
            matched: self.matched? == Some(true),
            depends_on_cidr: self.depends_on_cidr,
            mergeable: self.mergeable,
        })
    }
}

pub(super) struct RuleGroup {
    all: bool,
    applicable: bool,
    matched: bool,
    decisive: bool,
    error: Option<String>,
    depends_on_cidr: bool,
    independent_match: bool,
}

impl RuleGroup {
    pub(super) fn new(all: bool) -> Self {
        Self {
            all, applicable: false, matched: all, decisive: false, error: None,
            depends_on_cidr: false, independent_match: false,
        }
    }

    pub(super) fn include(&mut self, rule: RuleMatch) -> bool {
        self.depends_on_cidr |= rule.depends_on_cidr;
        match rule.matched {
            Ok(child) => {
                self.applicable |= child.is_some();
                self.decisive |= child == Some(!self.all);
                if self.all {
                    self.matched &= child == Some(true);
                } else if child == Some(true) {
                    self.matched = true;
                    self.independent_match |= !rule.depends_on_cidr;
                }
            }
            Err(error) => {
                self.applicable = true;
                self.error.get_or_insert(error);
            }
        }
        self.independent_match
    }

    pub(super) fn finish(self, invert: bool) -> RuleMatch {
        let matched = match self.error {
            Some(error) if !self.decisive => Err(error),
            _ => Ok(self.applicable.then_some(self.matched ^ invert)),
        };
        RuleMatch {
            matched,
            depends_on_cidr: self.depends_on_cidr && !self.independent_match,
            mergeable: false,
        }
    }

    pub(super) fn finish_provider(self, mergeable: bool) -> RuleMatch {
        RuleMatch { mergeable, ..self.finish(false) }
    }
}

/// Match a DefaultHeadlessRule.
/// Conditions of the same type are ANDed. Conditions of a non-matching type are ignored.
fn match_default_rule<R: Read>(r: &mut R, query: &Query) -> io::Result<RuleMatch> {
    let mut destination_only = true;
    let mut domain_seen = false;
    let mut domain_matched = false;
    let mut domain_error = None;
    let mut ip_seen = false;
    let mut ip_matched = false;
    loop {
        let item_type = read_u8(r)?;
        destination_only &= matches!(item_type, ITEM_FINAL | ITEM_DOMAIN | ITEM_DOMAIN_KEYWORD | ITEM_DOMAIN_REGEX | ITEM_IP_CIDR | ITEM_ADGUARD_DOMAIN);
        match item_type {
            ITEM_FINAL => {
                let invert = read_u8(r)? != 0;
                let (applicable, result) = match query {
                    Query::Domain(_) => (domain_seen, domain_seen && domain_matched),
                    Query::Ip(_) | Query::IpRange(..) => (ip_seen, ip_seen && ip_matched),
                };
                return Ok(RuleMatch {
                    matched: match domain_error {
                        Some(error) if !result => Err(error),
                        _ => Ok(applicable.then_some(result ^ invert)),
                    },
                    depends_on_cidr: ip_seen,
                    mergeable: destination_only && !invert && (domain_seen || ip_seen),
                });
            }
            ITEM_DOMAIN => {
                let set = SuccinctSet::read(r)?;
                let m = if let Query::Domain(d) = query {
                    set.match_domain(d)
                } else {
                    false
                };
                domain_seen = true;
                domain_matched = domain_matched || m;
            }
            ITEM_DOMAIN_KEYWORD => {
                let kws = read_string_list(r)?;
                let m = if let Query::Domain(d) = query {
                    kws.iter().any(|kw| d.contains(&kw.to_ascii_lowercase()))
                } else {
                    false
                };
                domain_seen = true;
                domain_matched = domain_matched || m;
            }
            ITEM_DOMAIN_REGEX => {
                let patterns = read_string_list(r)?;
                domain_seen |= !patterns.is_empty();
                if !domain_matched && let Query::Domain(domain) = query {
                    match match_patterns(&patterns, domain) {
                        Ok(hit) => domain_matched = hit,
                        Err(error) => domain_error = Some(error),
                    }
                }
            }
            ITEM_IP_CIDR => {
                let set = read_ip_set(r)?;
                let m = set.matches(query);
                ip_seen = true;
                ip_matched = ip_matched || m;
            }
            ITEM_SOURCE_IP_CIDR => {
                skip_ip_set(r)?;
            }
            ITEM_QUERY_TYPE => {
                skip_u16_list(r)?;
            }
            ITEM_NETWORK => {
                skip_string_list(r)?;
            }
            ITEM_SOURCE_PORT | ITEM_PORT => {
                skip_u16_list(r)?;
            }
            ITEM_SOURCE_PORT_RANGE
            | ITEM_PORT_RANGE
            | ITEM_PROCESS_NAME
            | ITEM_PROCESS_PATH
            | ITEM_PACKAGE_NAME
            | ITEM_WIFI_SSID
            | ITEM_WIFI_BSSID
            | ITEM_PROCESS_PATH_REGEX
            | ITEM_PACKAGE_NAME_REGEX => {
                skip_string_list(r)?;
            }
            ITEM_ADGUARD_DOMAIN => {
                let matcher = AdGuardMatcher::read(r)?;
                let m = if let Query::Domain(d) = query {
                    matcher.match_domain(d)
                } else {
                    false
                };
                domain_seen = true;
                domain_matched = domain_matched || m;
            }
            ITEM_NETWORK_TYPE => {
                skip_u8_list(r)?;
            }
            ITEM_NETWORK_IS_EXPENSIVE | ITEM_NETWORK_IS_CONSTRAINED => {
                // no data
            }
            ITEM_NETWORK_INTERFACE_ADDRESS => {
                let size = read_uvarint(r)? as usize;
                for _ in 0..size {
                    read_u8(r)?; // key
                    let count = read_uvarint(r)? as usize;
                    for _ in 0..count {
                        let addr_len = read_uvarint(r)? as usize;
                        skip_exact(r, addr_len)?;
                        skip_exact(r, 1)?; // prefix bits
                    }
                }
            }
            ITEM_DEFAULT_INTERFACE_ADDRESS => {
                let count = read_uvarint(r)? as usize;
                for _ in 0..count {
                    let addr_len = read_uvarint(r)? as usize;
                    skip_exact(r, addr_len)?;
                    skip_exact(r, 1)?;
                }
            }
            other => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unknown item type: {:#x}", other),
                ));
            }
        }
    }
}

fn match_rule<R: Read>(r: &mut R, query: &Query) -> io::Result<RuleMatch> {
    match read_u8(r)? {
        0 => match_default_rule(r, query),
        1 => match_logical_rule(r, query),
        t => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unknown rule type: {}", t),
        )),
    }
}

fn match_logical_rule<R: Read>(r: &mut R, query: &Query) -> io::Result<RuleMatch> {
    let mode = read_u8(r)?; // 0 = AND, 1 = OR
    let count = checked_len(read_uvarint(r)?, MAX_SRS_LIST_LEN)?;
    let mut group = RuleGroup::new(mode == 0);
    for _ in 0..count {
        group.include(match_rule(r, query)?);
    }
    Ok(group.finish(read_u8(r)? != 0))
}

// ---- SRS matching core ----

const SRS_VERSION_CURRENT: u8 = 5;

fn validate_srs_header(data: &[u8]) -> Result<(), String> {
    if data.len() < 4 || &data[0..3] != b"SRS" {
        return Err("invalid SRS magic".into());
    }
    let version = data[3];
    if !(1..=SRS_VERSION_CURRENT).contains(&version) {
        return Err(format!("unsupported SRS version: {}", version));
    }
    Ok(())
}

fn decompress_srs(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut decompressed = Vec::new();
    let mut reader = ZlibDecoder::new(&data[4..]).take(MAX_SRS_DECOMPRESSED + 1);
    reader
        .read_to_end(&mut decompressed)
        .map_err(|e| format!("decompress: {}", e))?;
    if decompressed.len() as u64 > MAX_SRS_DECOMPRESSED {
        return Err("decompress: SRS exceeds maximum size".into());
    }
    Ok(decompressed)
}

pub(crate) fn srs_match_bytes(data: &[u8], query: &Query) -> Result<bool, String> {
    Ok(binary_lookup(data, query)?.matched)
}

pub(crate) fn binary_lookup(data: &[u8], query: &Query) -> Result<ProviderMatch, String> {
    evaluate_binary(data, query)?.provider()
}

pub(super) fn evaluate_binary(data: &[u8], query: &Query) -> Result<RuleMatch, String> {
    validate_srs_header(data)?;
    let decompressed = decompress_srs(data)?;
    let mut cur = Cursor::new(&decompressed);
    let rule_count =
        checked_len(read_uvarint(&mut cur).map_err(|e| format!("read rule count: {}", e))?, MAX_SRS_LIST_LEN)
            .map_err(|e| format!("read rule count: {}", e))?;
    let mut group = RuleGroup::new(false);
    let mut mergeable = false;
    for i in 0..rule_count {
        let rule = match_rule(&mut cur, query).map_err(|e| format!("rule[{i}]: {e}"))?;
        mergeable = rule_count == 1 && rule.mergeable;
        if group.include(rule) {
            break;
        }
    }
    Ok(group.finish_provider(mergeable))
}

// ---- BoltDB minimal reader ----
// Reads bbolt database files to extract rule set content from the rule_set bucket.

const PAGE_HEADER_SIZE: usize = 16; // pgid(8) + flags(2) + count(2) + overflow(4)
const BRANCH_ELEM_SIZE: usize = 16; // pos(4) + ksize(4) + pgid(8)
const LEAF_ELEM_SIZE: usize = 16; // flags(4) + pos(4) + ksize(4) + vsize(4)
const BRANCH_PAGE_FLAG: u16 = 0x01;
const LEAF_PAGE_FLAG: u16 = 0x02;
const BUCKET_LEAF_FLAG: u32 = 0x01;

/// Read the page size from the meta page (byte offset 24 in the file).
fn bolt_page_size(data: &[u8]) -> usize {
    if data.len() < 28 {
        return 4096;
    }
    let ps = u32::from_le_bytes(data[24..28].try_into().unwrap()) as usize;
    if ps >= 512 && ps.is_power_of_two() {
        ps
    } else {
        4096
    }
}

/// Read the root bucket's pgid from the meta page with the highest txid.
/// Meta page layout (offsets within the page):
///   16: magic(u32), 20: version(u32), 24: pageSize(u32), 28: flags(u32)
///   32: root.root(u64), 40: root.sequence(u64)
///   48: freelist(u64), 56: pgid(u64), 64: txid(u64), 72: checksum(u64)
fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn read_valid_meta(data: &[u8], page_off: usize) -> Option<(u64, u64)> {
    let page = data.get(page_off..page_off.checked_add(80)?)?;
    let flags = u16::from_le_bytes(page[8..10].try_into().ok()?);
    if flags != 0 && flags & META_PAGE_FLAG == 0 {
        return None;
    }
    let magic = u32::from_le_bytes(page[16..20].try_into().ok()?);
    if magic != BOLT_MAGIC {
        return None;
    }
    let stored_sum = u64::from_le_bytes(page[72..80].try_into().ok()?);
    if stored_sum != 0 && fnv1a_64(&page[16..72]) != stored_sum {
        return None;
    }
    let root = u64::from_le_bytes(page[32..40].try_into().ok()?);
    let txid = u64::from_le_bytes(page[64..72].try_into().ok()?);
    Some((root, txid))
}

fn bolt_meta_root(data: &[u8], ps: usize) -> u64 {
    match (read_valid_meta(data, 0), read_valid_meta(data, ps)) {
        (Some((r0, t0)), Some((r1, t1))) => {
            if t1 >= t0 {
                r1
            } else {
                r0
            }
        }
        (Some((r0, _)), None) => r0,
        (None, Some((r1, _))) => r1,
        (None, None) => 0,
    }
}

/// Navigate the B-tree rooted at `pgid` to find `key`.
/// Returns `Some((is_bucket, value_bytes))` if found, `None` if not found.
fn bolt_btree_lookup(
    data: &[u8],
    ps: usize,
    pgid: u64,
    key: &[u8],
) -> io::Result<Option<(bool, Vec<u8>)>> {
    let mut curr = pgid;
    for _ in 0..BOLT_MAX_DEPTH {
        let off = (curr as usize).saturating_mul(ps);
        if off.saturating_add(PAGE_HEADER_SIZE) > data.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("page {} out of bounds (file size {})", curr, data.len()),
            ));
        }
        let overflow = u32::from_le_bytes(data[off + 12..off + 16].try_into().unwrap()) as usize;
        let page_end = overflow
            .checked_add(1)
            .and_then(|pages| pages.checked_mul(ps))
            .and_then(|len| len.checked_add(off))
            .unwrap_or(usize::MAX);
        if page_end > data.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "overflow page extends beyond file",
            ));
        }
        let page = &data[off..page_end];
        let flags = u16::from_le_bytes([page[8], page[9]]);
        let count = u16::from_le_bytes([page[10], page[11]]) as usize;

        if flags & BRANCH_PAGE_FLAG != 0 {
            curr = bolt_branch_child(page, count, key);
        } else if flags & LEAF_PAGE_FLAG != 0 {
            return Ok(bolt_leaf_lookup(page, count, key));
        } else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unexpected page flags {:#x} at pgid {}", flags, curr),
            ));
        }
    }
    Err(io::Error::new(io::ErrorKind::InvalidData, "B-tree too deep"))
}

/// Find the child pgid for `key` in a branch page.
/// Implements the same binary search as bbolt cursor.searchBranch.
fn bolt_branch_child(page: &[u8], count: usize, key: &[u8]) -> u64 {
    if count == 0 {
        return 0;
    }
    // Binary search: find first element index where elem.key >= key
    let mut lo = 0usize;
    let mut hi = count;
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let Some(elem_start) = mid
            .checked_mul(BRANCH_ELEM_SIZE)
            .and_then(|v| v.checked_add(PAGE_HEADER_SIZE))
        else {
            hi = mid;
            continue;
        };
        let Some(header) = page.get(elem_start..elem_start.saturating_add(BRANCH_ELEM_SIZE)) else {
            hi = mid;
            continue;
        };
        let pos = u32::from_le_bytes(header[0..4].try_into().unwrap()) as usize;
        let ksize = u32::from_le_bytes(header[4..8].try_into().unwrap()) as usize;
        let Some(k_start) = elem_start.checked_add(pos) else {
            hi = mid;
            continue;
        };
        let Some(k_end) = k_start.checked_add(ksize) else {
            hi = mid;
            continue;
        };
        let Some(k) = page.get(k_start..k_end) else {
            hi = mid;
            continue;
        };
        if k < key {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    // lo = first index where elem.key >= key
    // if exact match: use lo; if not exact and lo > 0: use lo-1; else use 0
    let is_exact = lo < count && {
        let exact = lo
            .checked_mul(BRANCH_ELEM_SIZE)
            .and_then(|v| v.checked_add(PAGE_HEADER_SIZE))
            .and_then(|es| {
                let header = page.get(es..es.checked_add(BRANCH_ELEM_SIZE)?)?;
                let pos = u32::from_le_bytes(header[0..4].try_into().ok()?) as usize;
                let ksize = u32::from_le_bytes(header[4..8].try_into().ok()?) as usize;
                let k_start = es.checked_add(pos)?;
                let k_end = k_start.checked_add(ksize)?;
                Some(page.get(k_start..k_end)? == key)
            });
        exact.unwrap_or(false)
    };
    let idx = if is_exact {
        lo
    } else if lo > 0 {
        lo - 1
    } else {
        0
    };
    idx.checked_mul(BRANCH_ELEM_SIZE)
        .and_then(|v| v.checked_add(PAGE_HEADER_SIZE))
        .and_then(|es| {
            let start = es.checked_add(8)?;
            let end = es.checked_add(16)?;
            page.get(start..end)
        })
        .map(|b| u64::from_le_bytes(b.try_into().unwrap()))
        .unwrap_or(u64::MAX)
}

/// Binary search for `key` in a leaf page.
/// Returns `Some((is_bucket, value_bytes))` if found.
fn bolt_leaf_lookup(page: &[u8], count: usize, key: &[u8]) -> Option<(bool, Vec<u8>)> {
    let mut lo = 0usize;
    let mut hi = count;
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let elem_start = mid
            .checked_mul(LEAF_ELEM_SIZE)
            .and_then(|v| v.checked_add(PAGE_HEADER_SIZE))?;
        let header = page.get(elem_start..elem_start.checked_add(LEAF_ELEM_SIZE)?)?;
        let elem_flags = u32::from_le_bytes(header[0..4].try_into().unwrap());
        let pos = u32::from_le_bytes(header[4..8].try_into().unwrap()) as usize;
        let ksize = u32::from_le_bytes(header[8..12].try_into().unwrap()) as usize;
        let vsize = u32::from_le_bytes(header[12..16].try_into().unwrap()) as usize;
        let k_start = elem_start.checked_add(pos)?;
        let k_end = k_start.checked_add(ksize)?;
        let k = page.get(k_start..k_end)?;
        match k.cmp(key) {
            std::cmp::Ordering::Equal => {
                let v = k_end
                    .checked_add(vsize)
                    .and_then(|v_end| page.get(k_end..v_end))
                    .map(|slice| slice.to_vec())
                    .unwrap_or_default();
                return Some((elem_flags & BUCKET_LEAF_FLAG != 0, v));
            }
            std::cmp::Ordering::Less => lo = mid + 1,
            std::cmp::Ordering::Greater => hi = mid,
        }
    }
    None
}

// ---- SavedBinary parser ----

const SAVED_BINARY_VERSION_CURRENT: u8 = 3;

fn read_length_prefixed<'a>(data: &'a [u8], pos: &mut usize) -> io::Result<&'a [u8]> {
    let mut cur = Cursor::new(&data[*pos..]);
    let len = read_uvarint(&mut cur)?;
    let start = *pos + cur.position() as usize;
    if len > (data.len() - start) as u64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid SavedBinary field length: {}", len),
        ));
    }
    let end = start + len as usize;
    *pos = end;
    Ok(&data[start..end])
}

fn read_saved_binary_content(data: &[u8], leading_hash: bool) -> io::Result<Vec<u8>> {
    let mut pos = 1usize;
    if leading_hash {
        read_length_prefixed(data, &mut pos)?;
    }
    Ok(read_length_prefixed(data, &mut pos)?.to_vec())
}

fn parse_saved_binary_content(data: &[u8]) -> io::Result<Vec<u8>> {
    let ver = *data.first().ok_or_else(|| {
        io::Error::new(io::ErrorKind::UnexpectedEof, "empty SavedBinary")
    })?;
    if !(1..=SAVED_BINARY_VERSION_CURRENT).contains(&ver) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unexpected SavedBinary version: {}", ver),
        ));
    }
    let content = read_saved_binary_content(data, false);
    if ver >= 3 {
        return content;
    }
    match content {
        Ok(content) if content.starts_with(b"SRS") => Ok(content),
        content => match read_saved_binary_content(data, true) {
            Ok(legacy) if legacy.starts_with(b"SRS") => Ok(legacy),
            _ => content,
        },
    }
}

const BOLT_MAGIC: u32 = 0xED0C_DAED;
const BOLT_MAX_DEPTH: usize = 64;

fn is_bolt(data: &[u8]) -> bool {
    let page0 = data
        .get(16..20)
        .is_some_and(|b| u32::from_le_bytes(b.try_into().unwrap()) == BOLT_MAGIC);
    if page0 {
        return true;
    }
    let ps = bolt_page_size(data);
    ps.checked_add(20)
        .and_then(|end| data.get(ps + 16..end))
        .is_some_and(|b| u32::from_le_bytes(b.try_into().unwrap()) == BOLT_MAGIC)
}

pub(crate) const NOT_BOLT: &str = "不是 sing-box 缓存数据库";

enum BoltBucket {
    Page(u64),
    Inline(Vec<u8>),
}

fn bolt_lookup(db: &[u8], ps: usize, bucket: &BoltBucket, key: &[u8]) -> io::Result<Option<(bool, Vec<u8>)>> {
    match bucket {
        BoltBucket::Page(pgid) => bolt_btree_lookup(db, ps, *pgid, key),
        BoltBucket::Inline(page) => {
            if page.len() < PAGE_HEADER_SIZE {
                return Ok(None);
            }
            let count = u16::from_le_bytes([page[10], page[11]]) as usize;
            Ok(bolt_leaf_lookup(page, count, key))
        }
    }
}

fn bolt_open_bucket(db: &[u8], ps: usize, parent: &BoltBucket, name: &[u8]) -> Result<Option<BoltBucket>, String> {
    let label = String::from_utf8_lossy(name.strip_prefix(&[0]).unwrap_or(name)).into_owned();
    let Some((is_bucket, value)) =
        bolt_lookup(db, ps, parent, name).map_err(|e| format!("读取 {label} 失败: {e}"))?
    else {
        return Ok(None);
    };
    if !is_bucket || value.len() < 8 {
        return Err(format!("{label} 数据无效"));
    }
    let root = u64::from_le_bytes(value[0..8].try_into().unwrap());
    if root != 0 {
        return Ok(Some(BoltBucket::Page(root)));
    }
    Ok(Some(BoltBucket::Inline(value.get(16..).unwrap_or_default().to_vec())))
}

pub(crate) fn cached_rule_set(db: &[u8], tag: &str, cache_id: Option<&str>) -> Result<Vec<u8>, String> {
    if !is_bolt(db) {
        return Err(NOT_BOLT.into());
    }
    let ps = bolt_page_size(db);
    let mut bucket = BoltBucket::Page(bolt_meta_root(db, ps));
    if let Some(id) = cache_id {
        let mut name = vec![0u8];
        name.extend_from_slice(id.as_bytes());
        bucket = bolt_open_bucket(db, ps, &bucket, &name)?
            .ok_or_else(|| format!("没有 cache_id 为 {id} 的缓存"))?;
    }
    let rule_sets = bolt_open_bucket(db, ps, &bucket, b"rule_set")?
        .ok_or_else(|| "没有缓存的规则集".to_string())?;
    let (_, saved) = bolt_lookup(db, ps, &rule_sets, tag.as_bytes())
        .map_err(|e| format!("读取规则集 {tag} 失败: {e}"))?
        .ok_or_else(|| format!("未缓存规则集 {tag}"))?;
    parse_saved_binary_content(&saved).map_err(|e| format!("解析缓存的规则集 {tag} 失败: {e}"))
}

// ---- rule enumeration ----

#[derive(Serialize, Clone)]
pub struct RuleEntry {
    #[serde(rename = "type")]
    pub rule_type: String,
    pub value: String,
}

impl SuccinctSet {
    /// DFS traverse the LOUDS trie and collect all stored domains.
    fn enumerate(&self) -> Vec<(String, String)> {
        const PREFIX: u8 = b'\r';
        const ROOT: u8 = b'\n';

        let mut results = Vec::new();
        // Stack: (node_id, bm_idx, path_so_far_reversed, from_root)
        let mut stack: Vec<(usize, usize, Vec<u8>, bool)> = vec![(0, 0, Vec::new(), false)];

        while let Some((node_id, start_bm_idx, path, from_root)) = stack.pop() {
            // First scan children to check for ROOT/PREFIX labels
            let mut has_suffix_marker = false;
            let mut bm_idx = start_bm_idx;
            loop {
                if get_bit(&self.label_bitmap, bm_idx) {
                    break;
                }
                let li = bm_idx.saturating_sub(node_id);
                if li >= self.labels.len() {
                    break;
                }
                let lbl = self.labels[li];
                if lbl == PREFIX || lbl == ROOT {
                    has_suffix_marker = true;
                    break;
                }
                bm_idx += 1;
            }

            // Emit entry for this node
            if !path.is_empty() {
                if has_suffix_marker {
                    // Has ROOT/PREFIX child → domain_suffix
                    let rev: Vec<u8> = path.iter().rev().copied().collect();
                    let suffix = String::from_utf8_lossy(&rev).into_owned();
                    results.push(("domain_suffix".to_string(), suffix));
                } else if !from_root && get_bit(&self.leaves, node_id) {
                    // Pure leaf without suffix marker → domain
                    let rev: Vec<u8> = path.iter().rev().copied().collect();
                    let domain = String::from_utf8_lossy(&rev).into_owned();
                    results.push(("domain".to_string(), domain));
                }
            }

            // Iterate children and recurse
            bm_idx = start_bm_idx;
            loop {
                if get_bit(&self.label_bitmap, bm_idx) {
                    break;
                }
                let Some(li) = bm_idx.checked_sub(node_id) else {
                    break;
                };
                if li >= self.labels.len() {
                    break;
                }
                let lbl = self.labels[li];

                if lbl == PREFIX {
                    // Already handled above
                } else if lbl == ROOT {
                    // Recurse into ROOT child for deeper entries
                    let child_node = count_zeros(&self.label_bitmap, bm_idx + 1);
                    if child_node > node_id {
                        let child_bm = select_ith_one(&self.label_bitmap, child_node - 1) + 1;
                        if child_bm > bm_idx
                            && path.len() < MAX_SRS_ENUM_DEPTH
                            && results.len() < MAX_SRS_ENUM_ENTRIES
                        {
                            stack.push((child_node, child_bm, path.clone(), true));
                        }
                    }
                } else {
                    // Regular character - recurse
                    let child_node = count_zeros(&self.label_bitmap, bm_idx + 1);
                    if child_node > node_id {
                        let child_bm = select_ith_one(&self.label_bitmap, child_node - 1) + 1;
                        if child_bm > bm_idx
                            && path.len() < MAX_SRS_ENUM_DEPTH
                            && results.len() < MAX_SRS_ENUM_ENTRIES
                        {
                            let mut child_path = path.clone();
                            child_path.push(lbl);
                            stack.push((child_node, child_bm, child_path, false));
                        }
                    }
                }

                bm_idx += 1;
            }
        }

        results
    }
}

impl AdGuardMatcher {
    fn enumerate(&self) -> Vec<(String, String)> {
        // AdGuard trie is similar but more complex; fall back to reporting it as opaque
        let mut results = self.set.enumerate();
        for r in &mut results {
            r.1 = r.1.replace(Self::SUFFIX as char, "");
            if r.0 == "domain" {
                r.0 = "domain".to_string();
            }
        }
        results.retain(|r| !r.1.is_empty());
        results
    }
}

fn block_end_v4(start: u32, prefix_len: u32) -> u32 {
    if prefix_len == 0 {
        u32::MAX
    } else {
        start | ((1u32 << (32 - prefix_len)) - 1)
    }
}

fn range_to_cidrs_v4(from: u32, to: u32) -> Vec<String> {
    let mut results = Vec::new();
    if from > to {
        return results;
    }
    let mut start = from;
    loop {
        // Largest block that starts at `start` is bounded by its alignment,
        // then shrunk until it no longer runs past `to`.
        let mut prefix_len = 32 - if start == 0 { 32 } else { start.trailing_zeros() };
        while prefix_len < 32 && block_end_v4(start, prefix_len) > to {
            prefix_len += 1;
        }
        results.push(format!("{}/{}", Ipv4Addr::from(start), prefix_len));
        let end = block_end_v4(start, prefix_len);
        if end >= to || end == u32::MAX {
            break;
        }
        start = end + 1;
    }
    results
}

fn block_end_v6(start: u128, prefix_len: u32) -> u128 {
    if prefix_len == 0 {
        u128::MAX
    } else {
        start | ((1u128 << (128 - prefix_len)) - 1)
    }
}

fn range_to_cidrs_v6(from: u128, to: u128) -> Vec<String> {
    let mut results = Vec::new();
    if from > to {
        return results;
    }
    let mut start = from;
    loop {
        let mut prefix_len = 128 - if start == 0 { 128 } else { start.trailing_zeros() };
        while prefix_len < 128 && block_end_v6(start, prefix_len) > to {
            prefix_len += 1;
        }
        results.push(format!("{}/{}", Ipv6Addr::from(start), prefix_len));
        let end = block_end_v6(start, prefix_len);
        if end >= to || end == u128::MAX {
            break;
        }
        start = end + 1;
    }
    results
}

impl IpSet {
    fn to_cidrs(&self) -> Vec<String> {
        let mut out = Vec::new();
        for &(f, t) in &self.ranges_v4 {
            out.extend(range_to_cidrs_v4(f, t));
        }
        for &(f, t) in &self.ranges_v6 {
            out.extend(range_to_cidrs_v6(f, t));
        }
        out
    }
}

fn read_u16_list<R: Read>(r: &mut R) -> io::Result<Vec<u16>> {
    let count = checked_len(read_uvarint(r)?, MAX_SRS_LIST_LEN)?;
    let mut v = Vec::with_capacity(count.min(4096));
    for _ in 0..count {
        let mut buf = [0u8; 2];
        r.read_exact(&mut buf)?;
        v.push(u16::from_be_bytes(buf));
    }
    Ok(v)
}

fn list_default_rule<R: Read>(r: &mut R) -> io::Result<Vec<RuleEntry>> {
    let mut entries = Vec::new();
    loop {
        let item_type = read_u8(r)?;
        match item_type {
            ITEM_FINAL => {
                let _invert = read_u8(r)?;
                return Ok(entries);
            }
            ITEM_DOMAIN => {
                let set = SuccinctSet::read(r)?;
                for (t, v) in set.enumerate() {
                    entries.push(RuleEntry {
                        rule_type: t,
                        value: v,
                    });
                }
            }
            ITEM_DOMAIN_KEYWORD => {
                for kw in read_string_list(r)? {
                    entries.push(RuleEntry {
                        rule_type: "domain_keyword".into(),
                        value: kw,
                    });
                }
            }
            ITEM_DOMAIN_REGEX => {
                for rx in read_string_list(r)? {
                    entries.push(RuleEntry {
                        rule_type: "domain_regex".into(),
                        value: rx,
                    });
                }
            }
            ITEM_IP_CIDR => {
                let set = read_ip_set(r)?;
                for cidr in set.to_cidrs() {
                    entries.push(RuleEntry {
                        rule_type: "ip_cidr".into(),
                        value: cidr,
                    });
                }
            }
            ITEM_SOURCE_IP_CIDR => {
                let set = read_ip_set(r)?;
                for cidr in set.to_cidrs() {
                    entries.push(RuleEntry {
                        rule_type: "source_ip_cidr".into(),
                        value: cidr,
                    });
                }
            }
            ITEM_QUERY_TYPE => {
                for qt in read_u16_list(r)? {
                    entries.push(RuleEntry {
                        rule_type: "query_type".into(),
                        value: qt.to_string(),
                    });
                }
            }
            ITEM_NETWORK => {
                for n in read_string_list(r)? {
                    entries.push(RuleEntry {
                        rule_type: "network".into(),
                        value: n,
                    });
                }
            }
            ITEM_SOURCE_PORT => {
                for p in read_u16_list(r)? {
                    entries.push(RuleEntry {
                        rule_type: "source_port".into(),
                        value: p.to_string(),
                    });
                }
            }
            ITEM_PORT => {
                for p in read_u16_list(r)? {
                    entries.push(RuleEntry {
                        rule_type: "port".into(),
                        value: p.to_string(),
                    });
                }
            }
            ITEM_SOURCE_PORT_RANGE => {
                for s in read_string_list(r)? {
                    entries.push(RuleEntry {
                        rule_type: "source_port_range".into(),
                        value: s,
                    });
                }
            }
            ITEM_PORT_RANGE => {
                for s in read_string_list(r)? {
                    entries.push(RuleEntry {
                        rule_type: "port_range".into(),
                        value: s,
                    });
                }
            }
            ITEM_PROCESS_NAME => {
                for s in read_string_list(r)? {
                    entries.push(RuleEntry {
                        rule_type: "process_name".into(),
                        value: s,
                    });
                }
            }
            ITEM_PROCESS_PATH => {
                for s in read_string_list(r)? {
                    entries.push(RuleEntry {
                        rule_type: "process_path".into(),
                        value: s,
                    });
                }
            }
            ITEM_PACKAGE_NAME => {
                for s in read_string_list(r)? {
                    entries.push(RuleEntry {
                        rule_type: "package_name".into(),
                        value: s,
                    });
                }
            }
            ITEM_WIFI_SSID => {
                for s in read_string_list(r)? {
                    entries.push(RuleEntry {
                        rule_type: "wifi_ssid".into(),
                        value: s,
                    });
                }
            }
            ITEM_WIFI_BSSID => {
                for s in read_string_list(r)? {
                    entries.push(RuleEntry {
                        rule_type: "wifi_bssid".into(),
                        value: s,
                    });
                }
            }
            ITEM_PROCESS_PATH_REGEX => {
                for s in read_string_list(r)? {
                    entries.push(RuleEntry {
                        rule_type: "process_path_regex".into(),
                        value: s,
                    });
                }
            }
            ITEM_PACKAGE_NAME_REGEX => {
                for s in read_string_list(r)? {
                    entries.push(RuleEntry {
                        rule_type: "package_name_regex".into(),
                        value: s,
                    });
                }
            }
            ITEM_ADGUARD_DOMAIN => {
                let matcher = AdGuardMatcher::read(r)?;
                for (t, v) in matcher.enumerate() {
                    entries.push(RuleEntry {
                        rule_type: t,
                        value: v,
                    });
                }
            }
            ITEM_NETWORK_TYPE => {
                let count = read_uvarint(r)? as usize;
                for _ in 0..count {
                    let b = read_u8(r)?;
                    entries.push(RuleEntry {
                        rule_type: "network_type".into(),
                        value: b.to_string(),
                    });
                }
            }
            ITEM_NETWORK_IS_EXPENSIVE => {
                entries.push(RuleEntry {
                    rule_type: "network_is_expensive".into(),
                    value: "true".into(),
                });
            }
            ITEM_NETWORK_IS_CONSTRAINED => {
                entries.push(RuleEntry {
                    rule_type: "network_is_constrained".into(),
                    value: "true".into(),
                });
            }
            ITEM_NETWORK_INTERFACE_ADDRESS => {
                let size = read_uvarint(r)? as usize;
                for _ in 0..size {
                    read_u8(r)?;
                    let count = read_uvarint(r)? as usize;
                    for _ in 0..count {
                        let addr_len = read_uvarint(r)? as usize;
                        skip_exact(r, addr_len)?;
                        skip_exact(r, 1)?;
                    }
                }
            }
            ITEM_DEFAULT_INTERFACE_ADDRESS => {
                let count = read_uvarint(r)? as usize;
                for _ in 0..count {
                    let addr_len = read_uvarint(r)? as usize;
                    skip_exact(r, addr_len)?;
                    skip_exact(r, 1)?;
                }
            }
            other => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unknown item type: {:#x}", other),
                ));
            }
        }
    }
}

fn list_rule<R: Read>(r: &mut R) -> io::Result<Vec<RuleEntry>> {
    match read_u8(r)? {
        0 => list_default_rule(r),
        1 => list_logical_rule(r),
        t => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unknown rule type: {}", t),
        )),
    }
}

fn list_logical_rule<R: Read>(r: &mut R) -> io::Result<Vec<RuleEntry>> {
    let _mode = read_u8(r)?;
    let count = read_uvarint(r)? as usize;
    let mut entries = Vec::new();
    for _ in 0..count {
        entries.extend(list_rule(r)?);
    }
    let _invert = read_u8(r)?;
    Ok(entries)
}

pub(crate) fn srs_list_bytes(data: &[u8]) -> Result<Vec<RuleEntry>, String> {
    validate_srs_header(data)?;
    let decompressed = decompress_srs(data)?;
    let mut cur = Cursor::new(&decompressed);
    let rule_count =
        checked_len(read_uvarint(&mut cur).map_err(|e| format!("read rule count: {}", e))?, MAX_SRS_LIST_LEN)
            .map_err(|e| format!("read rule count: {}", e))?;
    let mut entries = Vec::new();
    for i in 0..rule_count {
        match list_rule(&mut cur) {
            Ok(e) => entries.extend(e),
            Err(e) => return Err(format!("rule[{}]: {}", i, e)),
        }
    }
    Ok(entries)
}

pub fn srs_match(path: String, query: String) -> Result<bool, String> {
    let data = std::fs::read(&path).map_err(|e| format!("read '{}': {}", path, e))?;
    let q = parse_query(&query);
    srs_match_bytes(&data, &q)
}

#[derive(Serialize)]
pub struct ProviderDetails {
    pub entries: Vec<RuleEntry>,
    pub source: Option<String>,
}

pub fn srs_list_provider(
    working_dir: String,
    config_path: String,
    singbox_path: String,
    tag: String,
) -> Result<ProviderDetails, String> {
    let located = super::ruleset::resolve(&working_dir, &config_path, &singbox_path, &tag)?;
    Ok(ProviderDetails { entries: located.set.list()?, source: located.source.clone() })
}

pub fn srs_match_provider(
    working_dir: String,
    config_path: String,
    singbox_path: String,
    tag: String,
    query: String,
) -> Result<bool, String> {
    Ok(lookup_provider(&working_dir, &config_path, &singbox_path, &tag, &query)?.matched)
}

pub fn lookup_provider(dir: &str, config: &str, core: &str, tag: &str, query: &str) -> Result<ProviderMatch, String> {
    super::ruleset::resolve(dir, config, core, tag)?.set.lookup(&parse_query(query))
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, write::ZlibEncoder};
    use std::io::Write;

    fn saved_binary_legacy_fixture(version: u8, content: &[u8]) -> Vec<u8> {
        let mut data = vec![version, 16];
        data.extend_from_slice(&[0xAB; 16]);
        data.push(content.len() as u8);
        data.extend_from_slice(content);
        data.extend_from_slice(&1_700_000_000i64.to_be_bytes());
        data.extend_from_slice(&[4, b'e', b't', b'a', b'g']);
        if version >= 2 {
            data.extend_from_slice(&[3, 0x12, 0x34, 0x56]);
        }
        data
    }

    fn saved_binary_fixture(version: u8, content: &[u8]) -> Vec<u8> {
        let mut data = vec![version, content.len() as u8];
        data.extend_from_slice(content);
        data.extend_from_slice(&1_700_000_000i64.to_be_bytes());
        data.extend_from_slice(&[4, b'e', b't', b'a', b'g']);
        if version >= 2 {
            data.extend_from_slice(&[3, 0x12, 0x34, 0x56]);
        }
        if version >= 3 {
            data.extend_from_slice(&[2, 0xab, 0xcd]);
        }
        data
    }

    fn srs_fixture(version: u8, payload: &[u8]) -> Vec<u8> {
        let mut data = b"SRS".to_vec();
        data.push(version);
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(payload).unwrap();
        data.extend_from_slice(&encoder.finish().unwrap());
        data
    }

    fn v4(s: &str) -> u32 {
        u32::from_be_bytes(Ipv4Addr::from_str(s).unwrap().octets())
    }

    fn v6(s: &str) -> u128 {
        u128::from_be_bytes(Ipv6Addr::from_str(s).unwrap().octets())
    }

    #[test]
    fn saved_binary_legacy_hash_first_layout_extracts_srs_content() {
        let content = b"SRScompressed-rule-set";

        assert_eq!(
            parse_saved_binary_content(&saved_binary_legacy_fixture(2, content)).unwrap(),
            content
        );
    }

    #[test]
    fn saved_binary_rejects_unknown_version_and_bad_length() {
        let error = parse_saved_binary_content(&saved_binary_fixture(4, b"SRSrule-set"))
            .unwrap_err();
        assert_eq!(error.to_string(), "unexpected SavedBinary version: 4");

        assert!(parse_saved_binary_content(&[3, 200, b'S', b'R', b'S']).is_err());
        assert!(parse_saved_binary_content(&[]).is_err());
    }

    #[test]
    fn saved_binary_v2_extracts_srs_content() {
        let content = b"SRS\x02compressed-rule-set";

        assert_eq!(
            parse_saved_binary_content(&saved_binary_fixture(2, content)).unwrap(),
            content
        );
    }

    #[test]
    fn saved_binary_v3_extracts_srs_content() {
        let content = b"SRS\x03compressed-rule-set";

        assert_eq!(
            parse_saved_binary_content(&saved_binary_fixture(3, content)).unwrap(),
            content
        );
    }

    #[test]
    fn saved_binary_v1_extracts_content() {
        let content = br#"{"version":3,"rules":[]}"#;

        assert_eq!(
            parse_saved_binary_content(&saved_binary_fixture(1, content)).unwrap(),
            content
        );
    }

    #[test]
    fn saved_binary_rejects_truncated_content() {
        let mut data = saved_binary_fixture(2, b"SRS\x03abc");
        data.truncate(4);
        assert!(parse_saved_binary_content(&data).is_err());
    }

    const TEST_PAGE: usize = 4096;

    enum Node {
        Value(Vec<u8>),
        Inline(Vec<(Vec<u8>, Node)>),
        Page(u64),
    }

    fn leaf_page(entries: &[(Vec<u8>, Node)]) -> Vec<u8> {
        let mut sorted: Vec<&(Vec<u8>, Node)> = entries.iter().collect();
        sorted.sort_by(|a, b| a.0.cmp(&b.0));
        let count = sorted.len();
        let mut page = vec![0u8; PAGE_HEADER_SIZE + count * LEAF_ELEM_SIZE];
        page[8..10].copy_from_slice(&LEAF_PAGE_FLAG.to_le_bytes());
        page[10..12].copy_from_slice(&(count as u16).to_le_bytes());
        for (i, (key, node)) in sorted.into_iter().enumerate() {
            let (flags, value) = match node {
                Node::Value(v) => (0u32, v.clone()),
                Node::Inline(children) => {
                    let mut v = vec![0u8; 16];
                    v.extend_from_slice(&leaf_page(children));
                    (BUCKET_LEAF_FLAG, v)
                }
                Node::Page(pgid) => {
                    let mut v = pgid.to_le_bytes().to_vec();
                    v.extend_from_slice(&[0u8; 8]);
                    (BUCKET_LEAF_FLAG, v)
                }
            };
            let elem = PAGE_HEADER_SIZE + i * LEAF_ELEM_SIZE;
            let pos = (page.len() - elem) as u32;
            page[elem..elem + 4].copy_from_slice(&flags.to_le_bytes());
            page[elem + 4..elem + 8].copy_from_slice(&pos.to_le_bytes());
            page[elem + 8..elem + 12].copy_from_slice(&(key.len() as u32).to_le_bytes());
            page[elem + 12..elem + 16].copy_from_slice(&(value.len() as u32).to_le_bytes());
            page.extend_from_slice(key);
            page.extend_from_slice(&value);
        }
        page
    }

    fn bolt_fixture(root: Vec<(Vec<u8>, Node)>, extra: Vec<Vec<(Vec<u8>, Node)>>) -> Vec<u8> {
        let mut db = vec![0u8; TEST_PAGE * 2];
        for (meta, txid) in [(0usize, 1u64), (1, 0)] {
            let off = meta * TEST_PAGE;
            db[off + 16..off + 20].copy_from_slice(&BOLT_MAGIC.to_le_bytes());
            db[off + 24..off + 28].copy_from_slice(&(TEST_PAGE as u32).to_le_bytes());
            db[off + 32..off + 40].copy_from_slice(&2u64.to_le_bytes());
            db[off + 64..off + 72].copy_from_slice(&txid.to_le_bytes());
        }
        for entries in std::iter::once(root).chain(extra) {
            let mut page = leaf_page(&entries);
            page.resize(TEST_PAGE, 0);
            db.extend_from_slice(&page);
        }
        db
    }

    fn key(s: &[u8]) -> Vec<u8> {
        s.to_vec()
    }

    #[test]
    fn cached_rule_set_reads_inline_bucket_at_root() {
        let content = b"SRS\x03inline";
        let db = bolt_fixture(
            vec![(key(b"rule_set"), Node::Inline(vec![
                (key(b"awavenue-ads"), Node::Value(saved_binary_fixture(2, content))),
                (key(b"geosite-cn"), Node::Value(saved_binary_fixture(2, b"other"))),
            ]))],
            vec![],
        );

        assert_eq!(cached_rule_set(&db, "awavenue-ads", None).unwrap(), content);
        assert!(cached_rule_set(&db, "missing", None).unwrap_err().contains("未缓存规则集 missing"));
    }

    #[test]
    fn cached_rule_set_reads_page_bucket() {
        let content = b"SRS\x03paged";
        let db = bolt_fixture(
            vec![(key(b"rule_set"), Node::Page(3))],
            vec![vec![(key(b"awavenue-ads"), Node::Value(saved_binary_fixture(1, content)))]],
        );

        assert_eq!(cached_rule_set(&db, "awavenue-ads", None).unwrap(), content);
    }

    #[test]
    fn cached_rule_set_follows_cache_id_bucket() {
        let content = b"SRS\x03scoped";
        let db = bolt_fixture(
            vec![(key(b"\0phone"), Node::Inline(vec![
                (key(b"rule_set"), Node::Inline(vec![
                    (key(b"awavenue-ads"), Node::Value(saved_binary_fixture(2, content))),
                ])),
            ]))],
            vec![],
        );

        assert_eq!(cached_rule_set(&db, "awavenue-ads", Some("phone")).unwrap(), content);
        assert!(cached_rule_set(&db, "awavenue-ads", None).unwrap_err().contains("没有缓存的规则集"));
        assert!(cached_rule_set(&db, "awavenue-ads", Some("other")).unwrap_err().contains("cache_id"));
    }

    #[test]
    fn domain_regex_matches_binary_and_inversion() {
        for invert in [false, true] {
            let pattern = br"^api[0-9]+\.example\.com$";
            let mut payload = vec![1, 0, ITEM_DOMAIN_REGEX, 1, pattern.len() as u8];
            payload.extend_from_slice(pattern);
            payload.extend_from_slice(&[ITEM_FINAL, u8::from(invert)]);
            let data = srs_fixture(3, &payload);
            assert_eq!(srs_match_bytes(&data, &parse_query("api2.example.com")).unwrap(), !invert);
            assert_eq!(srs_match_bytes(&data, &parse_query("example.com")).unwrap(), invert);
        }
    }

    #[test]
    fn srs_v5_lists_package_name_regex() {
        let pattern = b"^com\\.example\\.";
        let mut payload = vec![1, 0, 0x17, 1, pattern.len() as u8];
        payload.extend_from_slice(pattern);
        payload.extend_from_slice(&[ITEM_FINAL, 0]);

        let entries = srs_list_bytes(&srs_fixture(5, &payload)).unwrap();

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].rule_type, "package_name_regex");
        assert_eq!(entries[0].value.as_bytes(), pattern);
    }

    #[test]
    fn srs_versions_one_through_five_are_supported() {
        for version in 1..=5 {
            assert!(
                srs_list_bytes(&srs_fixture(version, &[0]))
                    .unwrap()
                    .is_empty(),
                "SRS version {} should be supported",
                version
            );
        }

        let error = match srs_list_bytes(&srs_fixture(6, &[0])) {
            Ok(_) => panic!("SRS version 6 should be rejected"),
            Err(error) => error,
        };
        assert_eq!(error, "unsupported SRS version: 6");
    }

    fn range(q: &str) -> (String, String) {
        match parse_query(q) {
            Query::IpRange(f, t) => (f.to_string(), t.to_string()),
            other => panic!(
                "expected range, got {}",
                match other {
                    Query::Domain(d) => format!("domain({})", d),
                    Query::Ip(ip) => format!("ip({})", ip),
                    Query::IpRange(..) => unreachable!(),
                }
            ),
        }
    }

    #[test]
    fn v4_range_uses_largest_aligned_blocks() {
        assert_eq!(
            range_to_cidrs_v4(v4("1.0.1.240"), v4("1.0.1.255")),
            vec!["1.0.1.240/28"]
        );
        assert_eq!(
            range_to_cidrs_v4(v4("1.0.1.0"), v4("1.0.3.255")),
            vec!["1.0.1.0/24", "1.0.2.0/23"]
        );
        assert_eq!(
            range_to_cidrs_v4(v4("8.8.8.8"), v4("8.8.8.8")),
            vec!["8.8.8.8/32"]
        );
        assert_eq!(
            range_to_cidrs_v4(v4("0.0.0.0"), v4("0.0.0.1")),
            vec!["0.0.0.0/31"]
        );
        assert_eq!(
            range_to_cidrs_v4(0, u32::MAX),
            vec!["0.0.0.0/0"]
        );
    }

    #[test]
    fn v6_range_uses_largest_aligned_blocks() {
        assert_eq!(
            range_to_cidrs_v6(v6("240e:e1:a800::"), v6("240e:e1:a8ff:ffff:ffff:ffff:ffff:ffff")),
            vec!["240e:e1:a800::/40"]
        );
        assert_eq!(
            range_to_cidrs_v6(v6("2001:250::"), v6("2001:256:ffff:ffff:ffff:ffff:ffff:ffff")),
            vec!["2001:250::/30", "2001:254::/31", "2001:256::/32"]
        );
        assert_eq!(range_to_cidrs_v6(0, u128::MAX), vec!["::/0"]);
    }

    #[test]
    fn enumerated_cidrs_cover_the_original_range() {
        let (from, to) = (v4("1.0.1.13"), v4("1.0.7.200"));
        let mut cursor = from;
        for cidr in range_to_cidrs_v4(from, to) {
            let (net, plen) = cidr.split_once('/').unwrap();
            let net = v4(net);
            let plen: u32 = plen.parse().unwrap();
            assert_eq!(net, cursor, "block {} does not continue the range", cidr);
            cursor = block_end_v4(net, plen).wrapping_add(1);
        }
        assert_eq!(cursor, to + 1, "blocks do not cover the whole range");
    }

    #[test]
    fn query_accepts_plain_addresses() {
        assert!(matches!(parse_query("1.0.1.240"), Query::Ip(_)));
        assert!(matches!(parse_query("240e:e1:a800::1"), Query::Ip(_)));
        assert!(matches!(parse_query("example.com"), Query::Domain(_)));
        assert!(matches!(parse_query("163.com"), Query::Domain(_)));
    }

    #[test]
    fn query_accepts_cidr_notation() {
        assert_eq!(
            range("1.0.1.240/29"),
            ("1.0.1.240".into(), "1.0.1.247".into())
        );
        // Host bits outside the prefix are masked off.
        assert_eq!(range("1.0.1.245/29"), ("1.0.1.240".into(), "1.0.1.247".into()));
        assert_eq!(range("0.0.0.0/0"), ("0.0.0.0".into(), "255.255.255.255".into()));
        assert_eq!(
            range("240e:e1:a800::/40"),
            ("240e:e1:a800::".into(), "240e:e1:a8ff:ffff:ffff:ffff:ffff:ffff".into())
        );
    }

    #[test]
    fn query_accepts_truncated_addresses() {
        assert_eq!(
            range("240e:e1:a800"),
            ("240e:e1:a800::".into(), "240e:e1:a800:ffff:ffff:ffff:ffff:ffff".into())
        );
        assert_eq!(
            range("240e:e1:a800:"),
            ("240e:e1:a800::".into(), "240e:e1:a800:ffff:ffff:ffff:ffff:ffff".into())
        );
        assert_eq!(range("1.0.1"), ("1.0.1.0".into(), "1.0.1.255".into()));
        assert_eq!(range("1.0"), ("1.0.0.0".into(), "1.0.255.255".into()));
    }

    #[test]
    fn query_rejects_malformed_ip_like_input() {
        for bad in ["1.0.1.256", "1.0.1.240/33", "240e::e1::a800", "240e:zzzz", "1.0.1.240/x"] {
            assert!(
                matches!(parse_query(bad), Query::Domain(_)),
                "{} should fall back to a domain query",
                bad
            );
        }
    }

    #[test]
    fn ip_set_overlap() {
        let set = IpSet {
            ranges_v4: vec![(v4("1.0.1.0"), v4("1.0.1.255"))],
            ranges_v6: vec![(v6("240e::"), v6("240e:ffff::"))],
        };
        assert!(set.matches(&parse_query("1.0.1.240/29")));
        assert!(set.matches(&parse_query("1.0.1.7")));
        assert!(set.matches(&parse_query("1.0.0.0/8")));
        assert!(!set.matches(&parse_query("1.0.2.0/24")));
        assert!(set.matches(&parse_query("240e:0:1::")));
        // An IPv6 query must never be answered from the IPv4 ranges.
        assert!(!set.matches(&parse_query("2001:250::")));
        assert!(!set.matches(&parse_query("example.com")));
    }

    #[test]
    fn refresh_reloads_same_database_before_shared_cache_expires() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let db = dir.path().join("cache.db");
        std::fs::write(&config, r#"{"experimental":{"cache_file":{"enabled":true}},"route":{"rule_set":[{"type":"remote","tag":"remote","format":"binary"}]}}"#).unwrap();
        let store = |pattern: &[u8]| {
            let mut payload = vec![1, 0, ITEM_DOMAIN_REGEX, 1, pattern.len() as u8];
            payload.extend_from_slice(pattern);
            payload.extend_from_slice(&[ITEM_FINAL, 0]);
            let value = saved_binary_fixture(2, &srs_fixture(3, &payload));
            let entries = vec![(key(b"remote"), Node::Value(value))];
            std::fs::write(&db, bolt_fixture(vec![(key(b"rule_set"), Node::Inline(entries))], vec![])).unwrap();
        };
        let matches = |q: &str| srs_match_provider(
            dir.path().display().to_string(), config.display().to_string(), String::new(), "remote".into(), q.into(),
        ).unwrap();
        store(b"old");
        assert!(matches("old.test"));
        store(b"new");
        std::fs::write(dir.path().join("remote.srs"), srs_fixture(3,
            &[1, 0, ITEM_DOMAIN_REGEX, 1, 3, b'o', b'l', b'd', ITEM_FINAL, 0])).unwrap();
        provider_updated();
        assert!(matches("new.test"));
        assert!(!matches("old.test"));
    }

    #[test]
    fn inverted_logical_rule_requires_an_applicable_child() {
        let data = srs_fixture(3, &[1, 1, 1, 1, 0, ITEM_DOMAIN_REGEX, 1, 1, b'x', ITEM_FINAL, 0, 1]);
        assert!(!srs_match_bytes(&data, &parse_query("192.0.2.1")).unwrap());
        assert!(srs_match_bytes(&data, &parse_query("abc.test")).unwrap());
        assert!(!srs_match_bytes(&data, &parse_query("xyz.test")).unwrap());
    }

    #[test]
    fn binary_lookup_only_merges_a_single_non_inverted_destination() {
        let q = parse_query("abc.test");
        let rule = [0, ITEM_DOMAIN_REGEX, 1, 1, b'x', ITEM_FINAL, 0];
        let mut data = vec![1];
        data.extend(rule);
        let lookup = |data: &[u8]| binary_lookup(&srs_fixture(3, data), &q).unwrap();
        let hit = lookup(&data);
        assert!(hit.mergeable && !hit.matched);
        *data.last_mut().unwrap() = 1;
        let inverted = lookup(&data);
        assert!(!inverted.mergeable && inverted.matched);
        *data.last_mut().unwrap() = 0;
        data[0] = 2;
        data.extend(rule);
        assert!(!lookup(&data).mergeable);
    }

    #[test]
    fn binary_source_set_matches_independent_domains_in_either_order() {
        let ip = [0, ITEM_IP_CIDR, 1, 0, 0, 0, 0, 0, 0, 0, 1, 4, 10, 0, 0, 0, 4, 10, 255, 255, 255, ITEM_FINAL, 0];
        let name = [0, ITEM_DOMAIN_KEYWORD, 1, 3, b'f', b'o', b'o', ITEM_FINAL, 0];
        for (first, last) in [(&ip[..], &name[..]), (&name[..], &ip[..])] {
            let data = srs_fixture(3, &[&[2], first, last].concat());
            let hit = binary_lookup(&data, &parse_query("foo.test")).unwrap();
            assert!(hit.matched && !hit.depends_on_cidr);
            let miss = binary_lookup(&data, &parse_query("bar.test")).unwrap();
            assert!(!miss.matched && miss.depends_on_cidr);
        }
    }

    #[test]
    fn provider_details_expose_the_fallback_file_before_searching() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("fallback.json");
        std::fs::write(&file, r#"{"version":3,"rules":[{"domain":"foo.test"}]}"#).unwrap();
        let details = srs_list_provider(dir.path().to_string_lossy().into_owned(),
            String::new(), String::new(), "fallback".into()).unwrap();
        let value = serde_json::to_value(details).unwrap();
        assert_eq!(value["entries"][0]["value"], "foo.test");
        assert!(value["source"].as_str().unwrap().contains("fallback.json"));
    }

    #[test]
    fn binary_regex_does_not_hide_an_independent_match() {
        let q = parse_query("ok.test");
        let mut keyword = vec![ITEM_DOMAIN_KEYWORD, 1, 7];
        keyword.extend_from_slice(b"ok.test");
        let rule = |items: &[u8]| [&[0][..], items, &[ITEM_FINAL, 0]].concat();
        for pattern in [r"^\Qother.test\E$", r"^\157ther\.test$"] {
            let mut regex = vec![ITEM_DOMAIN_REGEX, 1, pattern.len() as u8];
            regex.extend_from_slice(pattern.as_bytes());
            for bytes in [
                [vec![2], rule(&regex), rule(&keyword)].concat(),
                [vec![2], rule(&keyword), rule(&regex)].concat(),
                [vec![1], rule(&[regex.clone(), keyword.clone()].concat())].concat(),
                [vec![1], rule(&[keyword.clone(), regex.clone()].concat())].concat(),
                [vec![1, 1, 1, 2], rule(&regex), rule(&keyword), vec![0]].concat(),
            ] {
                assert!(binary_lookup(&srs_fixture(3, &bytes), &q).unwrap().matched);
            }
            let inverted = [vec![1, 1, 1, 2], rule(&regex), rule(&keyword), vec![1]].concat();
            assert!(!binary_lookup(&srs_fixture(3, &inverted), &q).unwrap().matched);
            if pattern.contains(r"\157") {
                let network = rule(&[ITEM_NETWORK, 1, 3, b't', b'c', b'p']);
                let unknown = [vec![1, 1, 0, 2], rule(&regex), network, vec![1]].concat();
                assert!(binary_lookup(&srs_fixture(3, &unknown), &q).is_err());
            }
        }
    }

    #[test]
    fn go_quoted_patterns_preserve_literal_punctuation() {
        assert!(domain_regex_matches(r"^\Qother.test\E$", "other.test").unwrap());
        assert!(!domain_regex_matches(r"^\Qother.test\E$", "otherxtest").unwrap());
        assert!(domain_regex_matches(r"^\\Qtest$", r"\Qtest").unwrap());
    }
}
