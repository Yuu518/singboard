use super::ruleset;
use super::srs::{self, ProviderMatch};
use serde_json::Value;
use std::collections::HashMap;
use std::net::IpAddr;

pub fn parse_condition_items(body: &str) -> Vec<(String, String)> {
    condition_items(body, None)
}

fn starts_condition(tail: &str) -> bool {
    let name = tail.trim_start().bytes().take_while(|b| b.is_ascii_lowercase() || *b == b'_').count();
    name > 0 && tail.trim_start().as_bytes().get(name) == Some(&b'=')
}

fn condition_items(body: &str, originals: Option<&Originals>) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let bytes = body.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let key_start = i;
        while i < bytes.len() && (bytes[i].is_ascii_lowercase() || bytes[i] == b'_') {
            i += 1;
        }
        if i == key_start || i >= bytes.len() || bytes[i] != b'=' {
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            continue;
        }
        let key = body[key_start..i].to_owned();
        i += 1;
        let val_start = i;
        let mut end = None;
        if key == "domain_regex" && let Some(source) = originals {
            let raw = &body[i..];
            for length in raw.match_indices(char::is_whitespace).map(|(n, _)| n).chain([raw.len()]) {
                if length > 0 && (length == raw.len() || starts_condition(&raw[length..]))
                    && source.patterns.contains_key(&raw[..length])
                {
                    if end.is_some() {
                        return Vec::new();
                    }
                    end = Some(i + length);
                }
            }
        }
        if let Some(end) = end {
            i = end;
        } else if key == "domain_regex" || (i < bytes.len() && bytes[i] == b'[') {
            let mut nesting = 0usize;
            while i < bytes.len() {
                match bytes[i] {
                    b'\\' if i + 1 < bytes.len() => i += 1,
                    b'[' => nesting += 1,
                    b']' => nesting = nesting.saturating_sub(1),
                    b if nesting == 0 && b.is_ascii_whitespace() && !bytes[i - 1].is_ascii_whitespace()
                        && starts_condition(&body[i..]) => break,
                    _ => {}
                }
                i += 1;
            }
        } else {
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
        }
        let val = body[val_start..i].to_owned();
        if !val.is_empty() {
            out.push((key, val));
        }
    }
    out
}

pub fn rule_set_tags(payload: &str, originals: Option<&Originals>) -> Vec<String> {
    fn collect(payload: &str, originals: Option<&Originals>, depth: usize, tags: &mut Vec<String>) {
        if depth >= 32 {
            return;
        }
        for (_, term) in split_payload_terms(payload) {
            let term = term.trim();
            let group = term.strip_prefix('!').unwrap_or(term);
            if let Some(inner) = group.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
                collect(inner, originals, depth + 1, tags);
                continue;
            }
            for (key, value) in condition_items(term, originals) {
                if key == "rule_set" {
                    tags.extend(split_raw_values(&key, &value).into_iter().map(str::to_owned));
                }
            }
        }
    }
    let mut tags = Vec::new();
    collect(payload, originals, 0, &mut tags);
    tags
}

fn regex_list(raw: &str) -> bool {
    let body = &raw[1..raw.len() - 1];
    if !body.contains(char::is_whitespace) {
        return false;
    }
    let inner = body.strip_prefix('^').unwrap_or(body);
    if inner.contains(['^', '$', '(', '|', '[', '+', '*']) || inner.contains(r"\.") {
        return true;
    }
    if body.starts_with('^') || inner.contains(r"\-") {
        return false;
    }
    let is_range = |v: &str| v.len() >= 3 && v.as_bytes()[1] == b'-';
    !inner
        .split_whitespace()
        .all(|v| is_range(v) || matches!(v, r"\w" | r"\d" | r"\s"))
}

pub fn is_destination(key: &str) -> bool {
    matches!(
        key,
        "domain"
            | "domain_suffix"
            | "domain_keyword"
            | "domain_regex"
            | "ip_cidr"
            | "ip_is_private"
    )
}

pub fn split_raw_values<'a>(key: &str, raw: &'a str) -> Vec<&'a str> {
    if raw.starts_with('[') && raw.ends_with(']') && (key != "domain_regex" || regex_list(raw)) {
        raw[1..raw.len() - 1].split_whitespace().collect()
    } else {
        vec![raw]
    }
}

pub fn split_payload_terms(payload: &str) -> Vec<(Option<&'static str>, &str)> {
    let mut out = Vec::new();
    let payload = payload.trim();
    let mut start = 0;
    let mut depth = 0usize;
    let mut escaped = false;
    let mut in_class = false;
    let mut op = None;
    for (i, c) in payload.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '\\' => escaped = true,
            '[' => in_class = true,
            ']' => in_class = false,
            '(' if !in_class => depth += 1,
            ')' if !in_class => depth = depth.saturating_sub(1),
            ' ' if depth == 0 && !in_class && i >= start => {
                let next = if payload[i..].starts_with(" && ") {
                    "且"
                } else if payload[i..].starts_with(" || ") {
                    "或"
                } else {
                    continue;
                };
                out.push((op, &payload[start..i]));
                op = Some(next);
                start = i + 4;
            }
            _ => {}
        }
    }
    if start < payload.len() {
        out.push((op, &payload[start..]));
    }
    out
}

fn is_private_ip(addr: IpAddr) -> bool {
    match addr {
        IpAddr::V4(ip) => {
            ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_broadcast()
                || ip.is_unspecified()
                || (ip.octets()[0] == 100 && (ip.octets()[1] & 0b1100_0000) == 64)
        }
        IpAddr::V6(ip) => {
            ip.is_loopback()
                || ip.is_unspecified()
                || ip.is_unique_local()
                || ip.is_unicast_link_local()
        }
    }
}

fn eval_item_for_lookup(
    key: &str,
    raw: &str,
    q: &str,
    ip: Option<IpAddr>,
    ctx: &Lookup,
) -> Option<bool> {
    let list = split_raw_values(key, raw);
    match key {
        "domain_regex" => {
            if ip.is_some() {
                return Some(false);
            }
            let host = q.trim_end_matches('.').to_ascii_lowercase();
            if let Some(full) = ctx.originals.patterns.get(raw) {
                return srs::match_patterns(full.as_ref()?, &host).ok();
            }
            if let Some(body) = raw.strip_prefix('[').and_then(|v| v.strip_suffix(']'))
                && body.contains(char::is_whitespace)
            {
                let parts = body.split_whitespace().collect::<Vec<_>>();
                if parts.len() != 2 || body != parts.join(" ") {
                    return None;
                }
                let single = srs::domain_regex_matches(raw, &host).ok()?;
                let multiple = srs::domain_regex_matches(parts[0], &host).ok()?
                    || srs::domain_regex_matches(parts[1], &host).ok()?;
                return (single == multiple).then_some(single);
            }
            srs::domain_regex_matches(raw, &host).ok()
        }
        "domain" => {
            if ip.is_some() {
                return Some(false);
            }
            let host = q.trim_end_matches('.');
            Some(
                list.iter()
                    .any(|v| host.eq_ignore_ascii_case(v.trim_end_matches('.'))),
            )
        }
        "domain_suffix" => {
            if ip.is_some() {
                return Some(false);
            }
            let host = q.trim_end_matches('.').to_ascii_lowercase();
            Some(list.iter().any(|v| {
                let suffix = v
                    .trim_start_matches('.')
                    .trim_end_matches('.')
                    .to_ascii_lowercase();
                !suffix.is_empty()
                    && ((!v.starts_with('.') && host == suffix)
                        || host.ends_with(&format!(".{suffix}")))
            }))
        }
        "domain_keyword" => {
            if ip.is_some() {
                return Some(false);
            }
            let host = q.to_ascii_lowercase();
            Some(
                list.iter()
                    .any(|v| !v.is_empty() && host.contains(&v.to_ascii_lowercase())),
            )
        }
        "ip_cidr" => {
            ip?;
            let query = srs::parse_query(q);
            Some(list.iter().any(|cidr| ruleset::cidr_matches(cidr, &query)))
        }
        "ip_is_private" => {
            let addr = ip?;
            let expect = raw == "true";
            Some(is_private_ip(addr) == expect)
        }
        "ip_version" => {
            let addr = ip?;
            Some(matches!(
                (addr, raw),
                (IpAddr::V4(_), "4") | (IpAddr::V6(_), "6")
            ))
        }
        _ => None,
    }
}

fn and(left: Option<bool>, right: Option<bool>) -> Option<bool> {
    match (left, right) {
        (Some(false), _) | (_, Some(false)) => Some(false),
        (Some(true), Some(true)) => Some(true),
        _ => None,
    }
}

fn or(left: Option<bool>, right: Option<bool>) -> Option<bool> {
    match (left, right) {
        (Some(true), _) | (_, Some(true)) => Some(true),
        (Some(false), Some(false)) => Some(false),
        _ => None,
    }
}

fn eval_rule_sets(
    raw: &str,
    has_destination: bool,
    destination: Option<bool>,
    ctx: &mut Lookup,
) -> Option<bool> {
    let source = ctx.source.or_else(|| ctx.originals.sources.get(raw).copied().flatten());
    let mut result = Some(false);
    let mut all_merged = true;
    let mut all_required = true;
    for tag in split_raw_values("rule_set", raw) {
        let (matched, mergeable, depends_on_cidr) = if let Some(hit) = ctx.providers.get(tag) {
            (Some(hit.matched), hit.mergeable, hit.depends_on_cidr)
        } else if let Some(rule) = ctx.originals.unresolved.get(tag) {
            (None, rule.mergeable, rule.depends_on_cidr)
        } else {
            result = or(result, None);
            all_merged = false;
            all_required = false;
            continue;
        };
        let relation = if !mergeable {
            Some(false)
        } else if depends_on_cidr {
            source.map(|s| !s)
        } else {
            Some(true)
        };
        all_merged &= relation == Some(true);
        all_required &= relation == Some(false);
        let as_destination = if !has_destination {
            matched
        } else if mergeable {
            or(destination, matched)
        } else {
            and(destination, matched)
        };
        let as_source = and(destination, None);
        let branch = match (depends_on_cidr, source) {
            (true, Some(true)) => as_source,
            (true, None) if as_source != as_destination => None,
            _ => as_destination,
        };
        result = or(result, branch);
    }
    if all_merged != all_required {
        ctx.relations.insert(raw.to_owned(), all_merged);
    }
    if result == Some(false) && raw.contains("...") { None } else { result }
}

fn eval_term_for_lookup(body: &str, q: &str, ip: Option<IpAddr>, ctx: &mut Lookup) -> Option<bool> {
    let items = condition_items(body, Some(ctx.originals));
    if items.is_empty() {
        return None;
    }
    let mut required = Some(true);
    let has_destination = items.iter().any(|(k, _)| is_destination(k));
    let mut destination = Some(!has_destination);
    for (k, v) in &items {
        if k == "rule_set" {
            continue;
        }
        let mut result = eval_item_for_lookup(k, v, q, ip, ctx);
        if result == Some(false) && v.contains("...") {
            result = None;
        }
        if is_destination(k) {
            destination = or(destination, result);
        } else {
            required = and(required, result);
        }
    }
    let mut has_sets = false;
    for (k, v) in &items {
        if k == "rule_set" {
            has_sets = true;
            required = and(required, eval_rule_sets(v, has_destination, destination, ctx));
        }
    }
    if has_sets { required } else { and(required, destination) }
}

#[derive(Default)]
pub struct Originals {
    patterns: HashMap<String, Option<Vec<String>>>,
    sources: HashMap<String, Option<bool>>,
    unresolved: HashMap<String, srs::RuleMatch>,
}

fn remember<T: PartialEq>(map: &mut HashMap<String, Option<T>>, key: String, value: T) {
    map.entry(key)
        .and_modify(|old| {
            if old.as_ref() != Some(&value) {
                *old = None;
            }
        })
        .or_insert(Some(value));
}

fn summary(items: &[String]) -> String {
    if items.len() == 1 {
        items[0].clone()
    } else {
        format!("[{}]", items.join(" "))
    }
}

impl Originals {
    pub fn collect(&mut self, route: &Value) {
        for rule in route["rules"].as_array().into_iter().flatten() {
            self.collect(rule);
            let patterns = ruleset::listable(rule.get("domain_regex"));
            if !patterns.is_empty() {
                let key = summary(&patterns[..patterns.len().min(3)]);
                remember(&mut self.patterns, key, patterns);
            }
            let tags = ruleset::listable(rule.get("rule_set"));
            if !tags.is_empty() {
                let source = rule["rule_set_ip_cidr_match_source"] == true
                    || rule["rule_set_ipcidr_match_source"] == true;
                remember(&mut self.sources, summary(&tags), source);
            }
        }
    }
}

struct Lookup<'a> {
    providers: &'a HashMap<String, ProviderMatch>,
    originals: &'a Originals,
    source: Option<bool>,
    relations: &'a mut HashMap<String, bool>,
}

pub fn evaluate(
    rule: &Value,
    q: &str,
    providers: &HashMap<String, ProviderMatch>,
    originals: &Originals,
) -> Option<bool> {
    evaluate_with_relations(rule, q, providers, originals, &mut HashMap::new())
}

pub fn evaluate_with_relations(
    rule: &Value,
    q: &str,
    providers: &HashMap<String, ProviderMatch>,
    originals: &Originals,
    relations: &mut HashMap<String, bool>,
) -> Option<bool> {
    let payload = rule["payload"].as_str().unwrap_or("").trim();
    if rule["condition"].as_str() == Some("最终回退") || payload.is_empty() {
        return Some(true);
    }
    let host = q.split_once('/').map_or(q, |(h, _)| h);
    let ip = host.parse::<IpAddr>().ok();
    let source = rule["rule_set_ip_cidr_match_source"].as_bool();
    eval_expression(
        payload,
        q,
        ip,
        &mut Lookup {
            relations,
            providers,
            originals,
            source,
        },
        0,
    )
}

#[derive(Default)]
pub struct Results {
    pub providers: HashMap<String, ProviderMatch>,
    pub decisions: Vec<Option<bool>>,
    pub relations: Vec<HashMap<String, bool>>,
    pub references: Vec<Vec<String>>,
    pub notices: Vec<String>,
}

pub fn search(
    paths: Option<(&str, &str, &str)>,
    tags: &[String],
    rules: &[Value],
    query: &str,
) -> Results {
    let mut results = Results::default();
    let mut originals = Originals::default();
    if let Some((dir, config, core)) = paths {
        if let Some(config) = ruleset::load_config(config) {
            originals.collect(&config["route"]);
        }
        let parsed = srs::parse_query(query);
        for tag in tags {
            let hit = ruleset::resolve(dir, config, core, tag).and_then(|located| {
                if let Some(source) = &located.source
                    && !results.notices.contains(source)
                {
                    results.notices.push(source.clone());
                }
                located.set.evaluate(&parsed)
            });
            match hit {
                Ok(rule) => {
                    if let Err(error) = &rule.matched {
                        results.notices.push(format!("{tag} · {error}"));
                        originals.unresolved.insert(tag.clone(), rule);
                    } else if let Ok(hit) = rule.provider() {
                        results.providers.insert(tag.clone(), hit);
                    }
                }
                Err(e) => results.notices.push(format!("{tag} · {e}")),
            }
        }
    }
    for rule in rules {
        let payload = rule["payload"].as_str().unwrap_or_default();
        results.references.push(rule_set_tags(payload, Some(&originals)));
        let mut relations = HashMap::new();
        results.decisions.push(evaluate_with_relations(
            rule, query, &results.providers, &originals, &mut relations,
        ));
        results.relations.push(relations);
    }
    let unknown = results.decisions.iter().filter(|v| v.is_none()).count();
    if unknown > 0 {
        results.notices.push(format!(
            "{unknown} 条规则因条件或摘要不完整，无法确认是否命中"
        ));
    }
    results
}

fn eval_expression(
    payload: &str,
    q: &str,
    ip: Option<IpAddr>,
    ctx: &mut Lookup,
    depth: usize,
) -> Option<bool> {
    if depth >= 32 {
        return None;
    }
    let terms = split_payload_terms(payload);
    let mut acc: Option<bool> = None;
    for (op, term) in terms {
        let term = term.trim();
        let group = term.strip_prefix('!').unwrap_or(term);
        let val = if let Some(inner) = group.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
            eval_expression(inner, q, ip, ctx, depth + 1).map(|v| v != term.starts_with('!'))
        } else {
            eval_term_for_lookup(term, q, ip, ctx)
        };
        acc = match op {
            None => val,
            Some("且") => and(acc, val),
            Some("或") => or(acc, val),
            _ => None,
        };
    }
    acc
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn query(payload: &str, q: &str) -> Option<bool> {
        search(None, &[], &[json!({"payload":payload})], q).decisions[0]
    }

    #[test]
    fn full_regex_values_disambiguate_lists_classes_and_hidden_entries() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let rules = [
            json!({"payload":"domain_regex=[^foo bar]"}),
            json!({"payload":"domain_regex=[a-z 0-9_]"}),
            json!({"payload":"!(domain_regex=[^foo bar$ ^x$ ^y$])"}),
        ];
        assert_eq!(
            search(None, &[], &rules, "zzz.test").decisions,
            [None, None, None]
        );
        let config_data = json!({"route":{"rules":[
            {"domain_regex":["^foo","bar"]}, {"domain_regex":"[a-z 0-9_]"},
            {"type":"logical","rules":[{"domain_regex":["^foo bar$", "^x$", "^y$", "^zzz"]}]}
        ]}});
        std::fs::write(&config, config_data.to_string()).unwrap();
        let paths = Some(("", config.to_str().unwrap(), ""));
        assert_eq!(
            search(paths, &[], &rules, "zzz.test").decisions,
            [Some(false), Some(true), Some(false)]
        );
        assert_eq!(
            search(paths, &[], &rules, "foo.test").decisions,
            [Some(true), Some(true), Some(true)]
        );
    }

    #[test]
    fn both_clients_use_the_same_regex_ip_and_unknown_semantics() {
        assert_eq!(query(r"domain_regex=\Afoo\.test\z", "foo.test"), Some(true));
        assert_eq!(
            query(r"domain_regex=(?i)^FOO\.test$", "foo.test"),
            Some(true)
        );
        assert_eq!(query("!(domain_regex=(?=bad))", "foo.test"), None);
        assert_eq!(query("ip_is_private=true", "0.1.2.3"), Some(false));
        assert_eq!(query("ip_is_private=true", "0.0.0.0"), Some(true));
        assert_eq!(query("ip_is_private=true", "::1"), Some(true));
        assert_eq!(query("!(domain=a.test rule_set=b)", "b.test"), None);
        assert_eq!(
            query("!(domain=a.test || rule_set=unknown)", "z.test"),
            None
        );
        assert_eq!(
            query(
                "!(domain=a.test && domain=b.test) && domain=z.test",
                "z.test"
            ),
            Some(true)
        );
        assert_eq!(query("!(domain=[a.test b.test c.test...])", "z.test"), None);
        assert_eq!(
            query("ip_version=6 ip_cidr=10.0.0.0/8", "10.0.0.1"),
            Some(false)
        );
        assert_eq!(
            query("domain=exact.net && domain_suffix=example.com", "exact.net"),
            Some(false)
        );
    }

    #[test]
    fn source_cidr_never_becomes_a_destination_alternative() {
        let mut originals = Originals::default();
        let hits = HashMap::from([(
            "b".into(),
            ProviderMatch {
                matched: true,
                mergeable: true,
                depends_on_cidr: true,
            },
        )]);
        let rule = json!({"payload":"domain=a.test rule_set=b"});
        assert_eq!(evaluate(&rule, "10.1.2.3", &hits, &originals), None);
        originals
            .collect(&json!({"rules":[{"rule_set":"b","rule_set_ip_cidr_match_source":true}]}));
        assert_eq!(evaluate(&rule, "10.1.2.3", &hits, &originals), Some(false));
        let misses = HashMap::from([(
            "b".into(),
            ProviderMatch {
                depends_on_cidr: true,
                ..Default::default()
            },
        )]);
        let domains = HashMap::from([(
            "b".into(),
            ProviderMatch {
                matched: true,
                mergeable: true,
                ..Default::default()
            },
        )]);
        assert_eq!(
            evaluate(&rule, "foo.test", &domains, &originals),
            Some(true)
        );
        assert_eq!(
            evaluate(
                &json!({"payload":"!(rule_set=b)"}),
                "foo.test",
                &misses,
                &originals
            ),
            None
        );
        let mut dest = Originals::default();
        dest.collect(&json!({"rules":[{"rule_set":"b"}]}));
        assert_eq!(evaluate(&rule, "10.1.2.3", &hits, &dest), Some(true));
        originals.collect(&json!({"rules":[{"rule_set":"b"}]}));
        assert_eq!(evaluate(&rule, "10.1.2.3", &hits, &originals), None);
    }

    #[test]
    fn direct_cidr_uses_the_same_intersection_as_providers() {
        for (cidr, q, expected) in [
            ("10.2.0.0/16", "10.0.0.0/8", true),
            ("10.0.0.0/8", "10.2.0.0/16", true),
            ("10.2.0.1", "10.0.0.0/8", true),
            ("10.2.0.0/16", "11.0.0.0/8", false),
            ("2001:db8:1::/48", "2001:db8::/32", true),
            ("2001:db8:1::/48", "2001:db9::/32", false),
        ] {
            assert_eq!(query(&format!("ip_cidr={cidr}"), q), Some(expected));
        }
    }

    #[test]
    fn complete_regex_lists_preserve_equals_in_subsequent_patterns() {
        let mut originals = Originals::default();
        originals.collect(&json!({"rules":[{"domain_regex":["^foo","bar=baz"]}]}));
        let rules = json!({"payload":"domain_regex=[^foo bar=baz] network=tcp"});
        let domain = json!({"payload":"domain_regex=[^foo bar=baz]"});
        assert_eq!(evaluate(&domain, "foo.test", &HashMap::new(), &originals), Some(true));
        assert_eq!(evaluate(&rules, "other.test", &HashMap::new(), &originals), Some(false));
    }

    #[test]
    fn source_set_matches_independent_domains_in_either_order() {
        let ip = json!({"ip_cidr":"10.0.0.0/8"});
        let name = json!({"domain":"foo.test"});
        let row = json!({"payload":"rule_set=b","rule_set_ip_cidr_match_source":true});
        for rules in [json!([ip, name]), json!([name, ip])] {
            let set = ruleset::RuleSet::Source(json!({"rules":rules}));
            for (q, expected) in [("foo.test", Some(true)), ("other.test", None), ("10.0.0.1", None)] {
                let hit = set.lookup(&srs::parse_query(q)).unwrap();
                let hits = HashMap::from([("b".into(), hit)]);
                assert_eq!(evaluate(&row, q, &hits, &Originals::default()), expected);
            }
        }
    }

    #[test]
    fn ambiguous_pattern_boundaries_stay_unknown_under_inversion() {
        let mut originals = Originals::default();
        originals.collect(&json!({"rules":[
            {"domain_regex":"^foo","network":"tcp"},
            {"domain_regex":"^foo network=tcp"}
        ]}));
        let row = json!({"payload":"!(domain_regex=^foo network=tcp)"});
        assert_eq!(evaluate(&row, "foo.test", &HashMap::new(), &originals), None);
    }

    #[test]
    fn a_shorter_regex_only_competes_at_a_field_boundary() {
        let mut originals = Originals::default();
        originals.collect(&json!({"rules":[
            {"domain_regex":"^foo"},
            {"domain_regex":"^foo |^bar"}
        ]}));
        let row = json!({"payload":"domain_regex=^foo |^bar"});
        assert_eq!(evaluate(&row, "bar.test", &HashMap::new(), &originals), Some(true));
    }

    #[test]
    fn provider_references_share_the_exact_regex_boundaries_used_by_lookup() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let source = json!({"route":{"rules":[
            {"domain_regex":"^foo rule_set=b"},
            {"domain_regex":["^foo","rule_set=b","^bar"]},
            {"network":"tcp","rule_set":"b"}
        ]}});
        std::fs::write(&config, source.to_string()).unwrap();
        let rows = [
            json!({"payload":"domain_regex=^foo rule_set=b"}),
            json!({"payload":"domain_regex=[^foo rule_set=b ^bar]"}),
            json!({"payload":"network=tcp rule_set=b"}),
        ];
        let result = search(Some(("", config.to_str().unwrap(), "")), &[], &rows, "bar.test");
        assert_eq!(result.decisions, [Some(false), Some(true), None]);
        assert_eq!(result.references, [vec![], vec![], vec!["b"]]);
        assert!(rule_set_tags("domain_regex=[^foo rule_set=b ^bar]", None).is_empty());
    }

    #[test]
    fn mixed_rule_sets_keep_decisive_branches_in_both_orders() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        std::fs::write(&config, json!({"route":{"rule_set":[
            {"type":"inline","tag":"simple","rules":[{"domain":"foo.test"}]},
            {"type":"inline","tag":"multi","rules":[{"domain":"foo.test"},{"domain":"bar.test"}]}
        ]}}).to_string()).unwrap();
        let paths = Some(("", config.to_str().unwrap(), ""));
        let tags = ["simple".to_owned(), "multi".to_owned()];
        let rules = [
            "domain=foo.test rule_set=[simple multi]",
            "domain=foo.test rule_set=[multi simple]",
            "domain=other.test rule_set=[multi simple]",
            "domain=other.test rule_set=multi",
            "domain=foo.test rule_set=[missing multi]",
            "domain=other.test rule_set=[missing multi]",
            "!(domain=other.test rule_set=[simple multi])",
            "!(domain=other.test rule_set=[missing multi])",
        ].map(|payload| json!({"payload":payload}));
        let result = search(paths, &tags, &rules, "foo.test");
        assert_eq!(result.decisions, [
            Some(true), Some(true), Some(true), Some(false),
            Some(true), None, Some(false), None,
        ]);
    }

    #[test]
    fn a_known_outer_destination_survives_an_unresolved_mergeable_pattern() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        std::fs::write(&config, json!({"route":{"rule_set":[
            {"type":"inline","tag":"b","rules":[{"domain_regex":r"^\157ther\.test$"}]}
        ]}}).to_string()).unwrap();
        let rules = ["domain=ok.test rule_set=b", "!(rule_set=b)", "!(domain=ok.test rule_set=b)"]
            .map(|payload| json!({"payload":payload}));
        let result = search(Some(("", config.to_str().unwrap(), "")), &["b".into()], &rules, "ok.test");
        assert_eq!(result.decisions, [Some(true), None, Some(false)]);
        assert!(!result.providers.contains_key("b"));
    }

    #[test]
    fn ambiguous_source_does_not_make_a_domain_or_inversion_definitive() {
        let mut originals = Originals::default();
        originals.collect(&json!({"rules":[
            {"rule_set":"b","rule_set_ip_cidr_match_source":true}, {"rule_set":"b"}
        ]}));
        let hits = HashMap::from([("b".into(), ProviderMatch {
            matched: false, mergeable: true, depends_on_cidr: true,
        })]);
        for payload in ["domain=a.test rule_set=b", "!(rule_set=b)"] {
            assert_eq!(evaluate(&json!({"payload":payload}), "a.test", &hits, &originals), None);
        }
    }
}
