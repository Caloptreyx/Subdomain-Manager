use super::{
    DnsProvider, DnsRecordInput, DnsRecordType, ProviderRecord, StoredRecord, http_client,
    validate_zone_id,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{Arc, LazyLock, Weak},
};

/// PowerDNS Authoritative only ever exposes the `localhost` server.
const SERVER_ID: &str = "localhost";

/// Used when a template asks for the provider's "auto" ttl.
const AUTO_TTL: u32 = 300;

/// Stored (encrypted) credential: the API is self-hosted, so the base URL is
/// part of the credential alongside the key.
#[derive(Deserialize)]
struct Credential {
    api_url: String,
    api_key: String,
}

type RrsetLockKey = (String, String, String, DnsRecordType);

static RRSET_LOCKS: LazyLock<std::sync::Mutex<HashMap<RrsetLockKey, Weak<tokio::sync::Mutex<()>>>>> =
    LazyLock::new(|| std::sync::Mutex::new(HashMap::new()));

/// Per-RRset in-process lock so concurrent read-modify-write mutations on the
/// same `(api_url, zone, name, record_type)` don't clobber each other.
fn rrset_lock(
    api_url: &str,
    zone: &str,
    name: &str,
    record_type: DnsRecordType,
) -> Arc<tokio::sync::Mutex<()>> {
    let key = (
        api_url.to_string(),
        zone.to_ascii_lowercase(),
        name.to_ascii_lowercase(),
        record_type,
    );
    let mut map = RRSET_LOCKS.lock().unwrap_or_else(|err| err.into_inner());
    if let Some(existing) = map.get(&key).and_then(Weak::upgrade) {
        return existing;
    }
    if map.len() > 256 {
        map.retain(|_, lock| lock.strong_count() > 0);
    }
    let lock = Arc::new(tokio::sync::Mutex::new(()));
    map.insert(key, Arc::downgrade(&lock));
    lock
}

/// PowerDNS has no per-record ids - records live in RRsets keyed by name and
/// type. New record IDs are JSON-encoded; decoding remains backwards-compatible
/// with the legacy `"{type} {name} {content}"` format stored in existing rows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RecordKey {
    #[serde(rename = "t")]
    record_type: DnsRecordType,
    #[serde(rename = "n")]
    name: String,
    #[serde(rename = "c")]
    content: String,
}

impl RecordKey {
    fn encode(&self) -> String {
        serde_json::to_string(self).expect("failed to serialize powerdns record key")
    }

    fn decode(id: &str) -> anyhow::Result<Self> {
        if id.starts_with('{') {
            return serde_json::from_str::<Self>(id)
                .map_err(|_| anyhow::anyhow!("powerdns: malformed record id `{id}`"));
        }

        // Legacy space-delimited format: "{type} {name} {content}"
        let mut parts = id.splitn(3, ' ');
        let (Some(record_type), Some(name), Some(content)) =
            (parts.next(), parts.next(), parts.next())
        else {
            return Err(anyhow::anyhow!("powerdns: malformed record id `{id}`"));
        };

        let record_type = match record_type {
            "A" => DnsRecordType::A,
            "AAAA" => DnsRecordType::AAAA,
            "CNAME" => DnsRecordType::CNAME,
            "TXT" => DnsRecordType::TXT,
            "SRV" => DnsRecordType::SRV,
            _ => return Err(anyhow::anyhow!("powerdns: malformed record id `{id}`")),
        };

        Ok(Self {
            record_type,
            name: name.to_string(),
            content: content.to_string(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct PdnsRecord {
    content: String,
    #[serde(default)]
    disabled: bool,
}

#[derive(Debug, Clone, Default)]
struct ExistingRrset {
    records: Vec<PdnsRecord>,
    ttl: Option<u64>,
    comments: Vec<serde_json::Value>,
}

pub struct PowerDnsProvider {
    client: &'static reqwest::Client,
    api_url: String,
    zone: String,
    /// `{api_url}/api/v1/servers/localhost/zones/{encoded_zone}.`
    zone_url: String,
    key: String,
}

impl PowerDnsProvider {
    pub fn new(zone: &str, credential: &str) -> anyhow::Result<Self> {
        validate_zone_id("powerdns", zone)?;

        let credential: Credential = serde_json::from_str(credential).map_err(|_| {
            anyhow::anyhow!("powerdns: credential must be JSON with `api_url` and `api_key`")
        })?;

        let api_url = normalize_api_url(&credential.api_url)?;
        if credential.api_key.trim().is_empty() {
            return Err(anyhow::anyhow!("powerdns: api key is empty"));
        }

        let canonical_zone = canonical(zone);

        Ok(Self {
            client: http_client(),
            zone_url: format!(
                "{api_url}/api/v1/servers/{SERVER_ID}/zones/{}",
                urlencoding::encode(&canonical_zone)
            ),
            api_url,
            zone: canonical_zone,
            key: credential.api_key,
        })
    }

    fn request(&self, method: reqwest::Method) -> reqwest::RequestBuilder {
        self.client
            .request(method, &self.zone_url)
            .header("X-API-Key", &self.key)
    }

    /// The zone with its RRsets, filtered by `query` where the server
    /// supports it. `Ok(None)` if the zone does not exist.
    async fn zone(&self, query: &[(&str, &str)]) -> anyhow::Result<Option<serde_json::Value>> {
        let response = self
            .request(reqwest::Method::GET)
            .query(query)
            .send()
            .await?;

        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !response.status().is_success() {
            return Err(Self::response_error(response).await);
        }

        Ok(Some(response.json().await?))
    }

    /// Current records (with `disabled` flags), ttl, and comments of one RRset.
    /// `Ok(None)` if the zone does not exist.
    async fn rrset(
        &self,
        name: &str,
        record_type: DnsRecordType,
    ) -> anyhow::Result<Option<ExistingRrset>> {
        let record_type = format!("{record_type:?}");
        // Older PowerDNS versions ignore the filter and return every RRset,
        // hence the client-side filter below.
        let Some(body) = self
            .zone(&[("rrset_name", name), ("rrset_type", record_type.as_str())])
            .await?
        else {
            return Ok(None);
        };
        Ok(Some(parse_existing_rrset(&body, name, &record_type)))
    }

    async fn patch(&self, rrset: serde_json::Value) -> anyhow::Result<()> {
        let response = self
            .request(reqwest::Method::PATCH)
            .json(&serde_json::json!({ "rrsets": [rrset] }))
            .send()
            .await?;

        if !response.status().is_success() {
            return Err(Self::response_error(response).await);
        }

        Ok(())
    }

    /// Extracts the `error` field from a failed PowerDNS response.
    async fn response_error(response: reqwest::Response) -> anyhow::Error {
        let status = response.status();
        let body: serde_json::Value = response.json().await.unwrap_or_default();

        let message = body["error"].as_str().unwrap_or_default();

        anyhow::anyhow!(
            "powerdns: {}",
            if message.is_empty() {
                format!("request failed with status {status}")
            } else {
                message.to_string()
            }
        )
    }
}

fn parse_existing_rrset(body: &serde_json::Value, name: &str, record_type: &str) -> ExistingRrset {
    let Some(rrset) = body["rrsets"].as_array().and_then(|rrsets| {
        rrsets.iter().find(|rrset| {
            rrset["type"] == record_type
                && rrset["name"]
                    .as_str()
                    .is_some_and(|n| n.eq_ignore_ascii_case(name))
        })
    }) else {
        return ExistingRrset::default();
    };

    let records = rrset["records"]
        .as_array()
        .map(|records| {
            records
                .iter()
                .filter_map(|record| {
                    record["content"].as_str().map(|content| PdnsRecord {
                        content: content.to_string(),
                        disabled: record["disabled"].as_bool().unwrap_or(false),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let comments = rrset["comments"]
        .as_array()
        .cloned()
        .unwrap_or_default();

    ExistingRrset {
        records,
        ttl: rrset["ttl"].as_u64(),
        comments,
    }
}

/// Accepts the webserver root with or without a trailing `/` or `/api/v1`.
/// Rejects URLs with query strings, fragments, or embedded credentials.
fn normalize_api_url(url: &str) -> anyhow::Result<String> {
    let parsed = reqwest::Url::parse(url.trim())
        .map_err(|err| anyhow::anyhow!("powerdns: invalid api url: {err}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(anyhow::anyhow!("powerdns: api url must be http or https"));
    }
    if parsed.host_str().is_none() {
        return Err(anyhow::anyhow!("powerdns: api url must include a host"));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(anyhow::anyhow!(
            "powerdns: api url must not contain embedded credentials"
        ));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(anyhow::anyhow!(
            "powerdns: api url must not contain a query string or fragment"
        ));
    }

    let url = parsed.as_str().trim_end_matches('/');
    let url = url.strip_suffix("/api/v1").unwrap_or(url);
    Ok(url.trim_end_matches('/').to_string())
}

/// Absolute DNS name with the trailing dot PowerDNS requires.
fn canonical(name: &str) -> String {
    if name.ends_with('.') {
        name.to_string()
    } else {
        format!("{name}.")
    }
}

/// Escapes a single <=255-byte TXT character-string chunk in RFC 1035 / PowerDNS
/// zone-file format: `\` and `"` are backslash-escaped, and control/non-ASCII
/// bytes (`< 0x20` or `>= 0x7f`) are emitted as `\DDD`.
fn escape_txt_chunk(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() + 2);
    out.push('"');
    for &b in bytes {
        match b {
            b'\\' => out.push_str("\\\\"),
            b'"' => out.push_str("\\\""),
            0x20..=0x7e => out.push(b as char),
            _ => out.push_str(&format!("\\{b:03}")),
        }
    }
    out.push('"');
    out
}

/// Quotes TXT content, splitting it into <=255 raw-byte character-strings and
/// escaping control / non-ASCII bytes as `\DDD`.
fn txt_content(value: &str) -> String {
    let mut chunks = Vec::new();
    let mut chunk = String::new();
    for c in value.chars() {
        if chunk.len() + c.len_utf8() > 255 {
            chunks.push(std::mem::take(&mut chunk));
        }
        chunk.push(c);
    }
    if !chunk.is_empty() || chunks.is_empty() {
        chunks.push(chunk);
    }

    chunks
        .iter()
        .map(|chunk| escape_txt_chunk(chunk.as_bytes()))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Parses PowerDNS / RFC 1035 TXT zone-file content into raw byte chunks,
/// unescaping `\DDD`, `\"`, `\\` so equivalent representations compare equal.
fn parse_txt_chunks(raw: &str) -> Vec<Vec<u8>> {
    let bytes = raw.as_bytes();
    let mut i = 0;
    let mut chunks = Vec::new();

    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }

        let mut chunk = Vec::new();
        if bytes[i] == b'"' {
            i += 1;
            while i < bytes.len() && bytes[i] != b'"' {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    if i + 3 < bytes.len()
                        && bytes[i + 1].is_ascii_digit()
                        && bytes[i + 2].is_ascii_digit()
                        && bytes[i + 3].is_ascii_digit()
                    {
                        let d = (bytes[i + 1] - b'0') as u16 * 100
                            + (bytes[i + 2] - b'0') as u16 * 10
                            + (bytes[i + 3] - b'0') as u16;
                        if d <= 255 {
                            chunk.push(d as u8);
                            i += 4;
                            continue;
                        }
                    }
                    chunk.push(bytes[i + 1]);
                    i += 2;
                } else {
                    chunk.push(bytes[i]);
                    i += 1;
                }
            }
            if i < bytes.len() && bytes[i] == b'"' {
                i += 1;
            }
        } else {
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    chunk.push(bytes[i + 1]);
                    i += 2;
                } else {
                    chunk.push(bytes[i]);
                    i += 1;
                }
            }
        }
        chunks.push(chunk);
    }

    chunks
}

/// Record content in PowerDNS zone-file format.
fn record_content(record: &DnsRecordInput) -> String {
    match record.record_type {
        DnsRecordType::A | DnsRecordType::AAAA => record.content.clone(),
        DnsRecordType::CNAME => canonical(&record.content),
        DnsRecordType::TXT => txt_content(&record.content),
        DnsRecordType::SRV => format!(
            "{} {} {} {}",
            record.priority,
            record.weight,
            record.port,
            canonical(&record.content)
        ),
    }
}

/// Whether two content strings denote the same record. PowerDNS normalizes
/// what it stores (IPv6 compression, name case, TXT `\DDD` escapes), so
/// compare semantically.
fn content_matches(record_type: DnsRecordType, a: &str, b: &str) -> bool {
    match record_type {
        DnsRecordType::A | DnsRecordType::AAAA => {
            match (a.parse::<IpAddr>(), b.parse::<IpAddr>()) {
                (Ok(a), Ok(b)) => a == b,
                _ => a == b,
            }
        }
        DnsRecordType::CNAME | DnsRecordType::SRV => a.eq_ignore_ascii_case(b),
        DnsRecordType::TXT => a == b || parse_txt_chunks(a) == parse_txt_chunks(b),
    }
}

/// PATCH rrset replacing the whole RRset while preserving per-record `disabled`
/// flags and existing RRset `comments`.
fn replace_rrset(
    name: &str,
    record_type: DnsRecordType,
    ttl: u64,
    records: &[PdnsRecord],
    comments: &[serde_json::Value],
) -> serde_json::Value {
    let mut rrset = serde_json::json!({
        "name": name,
        "type": format!("{record_type:?}"),
        "ttl": ttl,
        "changetype": "REPLACE",
        "records": records
            .iter()
            .map(|record| serde_json::json!({
                "content": record.content,
                "disabled": record.disabled,
            }))
            .collect::<Vec<_>>(),
    });
    if !comments.is_empty() {
        rrset["comments"] = serde_json::Value::Array(comments.to_vec());
    }
    rrset
}

/// Whether a zone response has an RRset with records (of any type) named
/// `name` (canonical). RRsets that only carry comments don't count.
fn has_records_named(zone: &serde_json::Value, name: &str) -> bool {
    zone["rrsets"].as_array().is_some_and(|rrsets| {
        rrsets.iter().any(|rrset| {
            rrset["name"]
                .as_str()
                .is_some_and(|n| n.eq_ignore_ascii_case(name))
                && rrset["records"]
                    .as_array()
                    .is_some_and(|records| !records.is_empty())
        })
    })
}

fn parse_record_type(raw: &str) -> Option<DnsRecordType> {
    match raw {
        "A" => Some(DnsRecordType::A),
        "AAAA" => Some(DnsRecordType::AAAA),
        "CNAME" => Some(DnsRecordType::CNAME),
        "TXT" => Some(DnsRecordType::TXT),
        "SRV" => Some(DnsRecordType::SRV),
        _ => None,
    }
}

/// Parses managed records matching `canonical_name` from a PowerDNS zone response.
pub(crate) fn parse_zone_records(
    zone: &serde_json::Value,
    canonical_name: &str,
) -> Vec<ProviderRecord> {
    let Some(rrsets) = zone["rrsets"].as_array() else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for rrset in rrsets {
        let Some(name) = rrset["name"].as_str() else {
            continue;
        };
        if !name.eq_ignore_ascii_case(canonical_name) {
            continue;
        }
        let Some(record_type) = rrset["type"].as_str().and_then(parse_record_type) else {
            continue;
        };
        let Some(records) = rrset["records"].as_array() else {
            continue;
        };
        let fqdn = name.trim_end_matches('.').to_string();

        for rec in records {
            if rec["disabled"].as_bool().unwrap_or(false) {
                continue;
            }
            let Some(raw_content) = rec["content"].as_str() else {
                continue;
            };
            let id = RecordKey {
                record_type,
                name: name.to_string(),
                content: raw_content.to_string(),
            }
            .encode();

            match record_type {
                DnsRecordType::SRV => {
                    let mut parts = raw_content.split_whitespace();
                    let priority = parts
                        .next()
                        .and_then(|v| v.parse::<u16>().ok())
                        .unwrap_or(0);
                    let weight = parts
                        .next()
                        .and_then(|v| v.parse::<u16>().ok())
                        .unwrap_or(0);
                    let port = parts
                        .next()
                        .and_then(|v| v.parse::<u16>().ok())
                        .unwrap_or(0);
                    let target = parts
                        .next()
                        .unwrap_or_default()
                        .trim_end_matches('.')
                        .to_string();
                    out.push(ProviderRecord {
                        id,
                        record_type,
                        name: fqdn.clone(),
                        content: target,
                        priority,
                        weight,
                        port,
                        proxied: false,
                    });
                }
                DnsRecordType::CNAME => {
                    out.push(ProviderRecord {
                        id,
                        record_type,
                        name: fqdn.clone(),
                        content: raw_content.trim_end_matches('.').to_string(),
                        priority: 0,
                        weight: 0,
                        port: 0,
                        proxied: false,
                    });
                }
                DnsRecordType::TXT => {
                    let chunks = parse_txt_chunks(raw_content);
                    let joined: Vec<u8> = chunks.into_iter().flatten().collect();
                    let content = String::from_utf8_lossy(&joined).into_owned();
                    out.push(ProviderRecord {
                        id,
                        record_type,
                        name: fqdn.clone(),
                        content,
                        priority: 0,
                        weight: 0,
                        port: 0,
                        proxied: false,
                    });
                }
                DnsRecordType::A | DnsRecordType::AAAA => {
                    out.push(ProviderRecord {
                        id,
                        record_type,
                        name: fqdn.clone(),
                        content: raw_content.to_string(),
                        priority: 0,
                        weight: 0,
                        port: 0,
                        proxied: false,
                    });
                }
            }
        }
    }

    out
}

#[async_trait::async_trait]
impl DnsProvider for PowerDnsProvider {
    async fn verify(&self) -> anyhow::Result<String> {
        let response = self
            .request(reqwest::Method::GET)
            .query(&[("rrsets", "false")])
            .send()
            .await?;

        if !response.status().is_success() {
            return Err(Self::response_error(response).await);
        }

        let body: serde_json::Value = response.json().await?;
        body["name"]
            .as_str()
            .map(|name| name.trim_end_matches('.').to_string())
            .ok_or_else(|| anyhow::anyhow!("powerdns: zone response missing name"))
    }

    async fn name_in_use(&self, fqdn: &str) -> anyhow::Result<bool> {
        let name = canonical(fqdn);
        // Older PowerDNS versions ignore the filter and return every RRset
        let zone = self
            .zone(&[("rrset_name", name.as_str())])
            .await?
            .ok_or_else(|| anyhow::anyhow!("powerdns: zone not found"))?;
        Ok(has_records_named(&zone, &name))
    }

    async fn list_records(&self, fqdns: &[&str]) -> anyhow::Result<Vec<ProviderRecord>> {
        let mut results = Vec::new();
        let mut seen: Vec<String> = Vec::with_capacity(fqdns.len());
        for &fqdn in fqdns {
            let name = canonical(fqdn);
            if seen.iter().any(|existing| existing.eq_ignore_ascii_case(&name)) {
                continue;
            }
            seen.push(name.clone());

            let zone = self
                .zone(&[("rrset_name", name.as_str())])
                .await?
                .ok_or_else(|| anyhow::anyhow!("powerdns: zone not found"))?;
            results.extend(parse_zone_records(&zone, &name));
        }
        Ok(results)
    }

    // RRsets can only be replaced as a whole, so creating and deleting are
    // read-modify-write serialized per RRset via `rrset_lock`.
    // Records are addressed by content, so an identical record that already
    // exists is refused rather than adopted: deleting it later would remove
    // a record this extension did not create.
    async fn create_record(&self, record: &DnsRecordInput) -> anyhow::Result<StoredRecord> {
        let name = canonical(&record.name);
        let content = record_content(record);

        let lock = rrset_lock(&self.api_url, &self.zone, &name, record.record_type);
        let _guard = lock.lock().await;

        let mut existing = self
            .rrset(&name, record.record_type)
            .await?
            .ok_or_else(|| anyhow::anyhow!("powerdns: zone not found"))?;
        if existing
            .records
            .iter()
            .any(|r| content_matches(record.record_type, &r.content, &content))
        {
            return Err(anyhow::anyhow!(
                "powerdns: {:?} record {name} {content} already exists",
                record.record_type
            ));
        }

        let requested_ttl = u64::from(if record.ttl == 0 { AUTO_TTL } else { record.ttl });
        let ttl = if !existing.records.is_empty() {
            existing.ttl.unwrap_or(requested_ttl)
        } else {
            requested_ttl
        };

        existing.records.push(PdnsRecord {
            content: content.clone(),
            disabled: false,
        });

        self.patch(replace_rrset(
            &name,
            record.record_type,
            ttl,
            &existing.records,
            &existing.comments,
        ))
        .await?;

        Ok(StoredRecord {
            id: RecordKey {
                record_type: record.record_type,
                name,
                content,
            }
            .encode(),
            record_type: record.record_type,
            name: record.name.clone(),
            content: record.content.clone(),
        })
    }

    async fn delete_record(&self, id: &str) -> anyhow::Result<()> {
        let key = RecordKey::decode(id)?;

        let lock = rrset_lock(&self.api_url, &self.zone, &key.name, key.record_type);
        let _guard = lock.lock().await;

        let Some(existing) = self.rrset(&key.name, key.record_type).await? else {
            return Ok(());
        };
        let remaining: Vec<PdnsRecord> = existing
            .records
            .iter()
            .filter(|r| !content_matches(key.record_type, &r.content, &key.content))
            .cloned()
            .collect();
        if remaining.len() == existing.records.len() {
            return Ok(());
        }

        let rrset = if remaining.is_empty() {
            serde_json::json!({
                "name": key.name,
                "type": format!("{:?}", key.record_type),
                "changetype": "DELETE",
            })
        } else {
            replace_rrset(
                &key.name,
                key.record_type,
                existing.ttl.unwrap_or(AUTO_TTL.into()),
                &remaining,
                &existing.comments,
            )
        };

        self.patch(rrset).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(record_type: DnsRecordType, content: &str) -> DnsRecordInput {
        DnsRecordInput {
            record_type,
            name: "_minecraft._tcp.mc.example.com".to_string(),
            content: content.to_string(),
            ttl: 0,
            proxied: false,
            priority: 10,
            weight: 5,
            port: 25565,
        }
    }

    #[test]
    fn api_url_accepts_root_or_api_path_and_rejects_unsafe_components() {
        for url in [
            "http://127.0.0.1:8081",
            "http://127.0.0.1:8081/",
            "http://127.0.0.1:8081/api/v1",
            "http://127.0.0.1:8081/api/v1/",
        ] {
            assert_eq!(normalize_api_url(url).unwrap(), "http://127.0.0.1:8081");
        }
        for bad in [
            "ftp://127.0.0.1",
            "127.0.0.1:8081",
            "http://127.0.0.1:8081?foo=bar",
            "http://127.0.0.1:8081#frag",
            "http://user@127.0.0.1:8081",
            "http://user:pass@127.0.0.1:8081",
        ] {
            assert!(normalize_api_url(bad).is_err(), "{bad} should be rejected");
        }
    }

    #[test]
    fn constructor_validates_zone_and_encodes_url() {
        let cred = r#"{"api_url":"http://127.0.0.1:8081","api_key":"secret"}"#;
        let provider = PowerDnsProvider::new("example.com", cred).unwrap();
        assert_eq!(
            provider.zone_url,
            "http://127.0.0.1:8081/api/v1/servers/localhost/zones/example.com."
        );

        assert!(PowerDnsProvider::new("../other", cred).is_err());
        assert!(PowerDnsProvider::new("example.com?x=1", cred).is_err());
        assert!(PowerDnsProvider::new("example.com", r#"{"api_url":"http://127.0.0.1:8081","api_key":"   "}"#).is_err());
    }

    #[test]
    fn content_formats_and_non_ascii_txt_roundtrip() {
        assert_eq!(
            record_content(&record(DnsRecordType::SRV, "mc.example.com")),
            "10 5 25565 mc.example.com."
        );
        assert_eq!(
            record_content(&record(DnsRecordType::CNAME, "node.example.net")),
            "node.example.net."
        );
        assert_eq!(
            record_content(&record(DnsRecordType::TXT, r#"say "hi" \o/"#)),
            r#""say \"hi\" \\o/""#
        );

        // Non-ASCII and control bytes are escaped as \DDD
        let encoded = txt_content("café\n");
        assert_eq!(encoded, r#""caf\195\169\010""#);
        // Matches both escaped PowerDNS response and raw UTF-8 representation
        assert!(content_matches(DnsRecordType::TXT, &encoded, r#""caf\195\169\010""#));
        assert!(content_matches(DnsRecordType::TXT, &encoded, "\"café\n\""));
        assert!(!content_matches(DnsRecordType::TXT, &encoded, "\"cafe\n\""));
    }

    #[test]
    fn long_txt_is_split_into_character_strings() {
        let content = txt_content(&"a".repeat(300));
        assert_eq!(
            content,
            format!("\"{}\" \"{}\"", "a".repeat(255), "a".repeat(45))
        );
        assert_eq!(txt_content(""), "\"\"");
    }

    #[test]
    fn content_matches_normalized_forms() {
        assert!(content_matches(
            DnsRecordType::AAAA,
            "2001:db8::1",
            "2001:0db8:0000::0001"
        ));
        assert!(content_matches(
            DnsRecordType::SRV,
            "0 5 25565 MC.example.com.",
            "0 5 25565 mc.example.com."
        ));
        assert!(!content_matches(DnsRecordType::TXT, "\"A\"", "\"a\""));
    }

    #[test]
    fn replace_rrset_preserves_disabled_and_comments() {
        let zone = serde_json::json!({
            "rrsets": [{
                "name": "mc.example.com.",
                "type": "A",
                "ttl": 600,
                "records": [
                    { "content": "198.51.100.1", "disabled": true },
                    { "content": "198.51.100.2", "disabled": false }
                ],
                "comments": [
                    { "content": "manual note", "account": "admin", "modified_at": 1700000000 }
                ]
            }]
        });

        let existing = parse_existing_rrset(&zone, "mc.example.com.", "A");
        assert_eq!(existing.ttl, Some(600));
        assert_eq!(existing.records.len(), 2);
        assert!(existing.records[0].disabled);
        assert!(!existing.records[1].disabled);
        assert_eq!(existing.comments.len(), 1);

        let payload = replace_rrset(
            "mc.example.com.",
            DnsRecordType::A,
            existing.ttl.unwrap(),
            &existing.records,
            &existing.comments,
        );
        assert_eq!(payload["records"][0]["disabled"], true);
        assert_eq!(payload["records"][1]["disabled"], false);
        assert_eq!(payload["comments"][0]["content"], "manual note");
    }

    #[test]
    fn has_records_named_checks_every_type_but_skips_empty_rrsets() {
        // older PowerDNS versions return every RRset, whatever the filter
        let zone = serde_json::json!({
            "name": "example.com.",
            "rrsets": [
                { "name": "Play.example.com.", "type": "A", "ttl": 300,
                  "records": [{ "content": "198.51.100.1", "disabled": false }] },
                { "name": "status.example.com.", "type": "TXT", "ttl": 300,
                  "records": [{ "content": "\"x\"", "disabled": true }] },
                { "name": "old.example.com.", "type": "A", "records": [],
                  "comments": [{ "content": "kept", "account": "" }] },
            ],
        });
        assert!(has_records_named(&zone, "play.example.com."));
        assert!(has_records_named(&zone, "status.example.com."));
        assert!(!has_records_named(&zone, "old.example.com."));
        assert!(!has_records_named(&zone, "mc.example.com."));
        assert!(!has_records_named(&serde_json::json!({}), "play.example.com."));
    }

    #[test]
    fn record_key_roundtrips_json_and_legacy_formats() {
        let id = RecordKey {
            record_type: DnsRecordType::SRV,
            name: "_minecraft._tcp.mc.example.com.".to_string(),
            content: "10 5 25565 mc.example.com.".to_string(),
        }
        .encode();
        assert!(id.starts_with('{'));
        let key = RecordKey::decode(&id).unwrap();
        assert_eq!(key.record_type, DnsRecordType::SRV);
        assert_eq!(key.name, "_minecraft._tcp.mc.example.com.");
        assert_eq!(key.content, "10 5 25565 mc.example.com.");

        // Backwards-compatible legacy format
        let legacy =
            RecordKey::decode("SRV _minecraft._tcp.mc.example.com. 10 5 25565 mc.example.com.")
                .unwrap();
        assert_eq!(legacy.record_type, DnsRecordType::SRV);
        assert_eq!(legacy.name, "_minecraft._tcp.mc.example.com.");
        assert_eq!(legacy.content, "10 5 25565 mc.example.com.");

        assert!(RecordKey::decode("MX example.com. 10 mail.").is_err());
        assert!(RecordKey::decode("{invalid json").is_err());
    }

    #[test]
    fn parse_zone_records_decodes_srv_txt_and_skips_disabled() {
        let zone = serde_json::json!({
            "name": "example.com.",
            "rrsets": [
                {
                    "name": "mc.example.com.",
                    "type": "A",
                    "records": [
                        { "content": "203.0.113.10", "disabled": false },
                        { "content": "203.0.113.99", "disabled": true }
                    ]
                },
                {
                    "name": "_minecraft._tcp.mc.example.com.",
                    "type": "SRV",
                    "records": [
                        { "content": "0 5 25565 mc.example.com.", "disabled": false }
                    ]
                },
                {
                    "name": "mc.example.com.",
                    "type": "TXT",
                    "records": [
                        { "content": "\"hello\" \" world\"", "disabled": false }
                    ]
                }
            ]
        });

        let a_and_txt = parse_zone_records(&zone, "mc.example.com.");
        assert_eq!(a_and_txt.len(), 2);
        assert_eq!(a_and_txt[0].record_type, DnsRecordType::A);
        assert_eq!(a_and_txt[0].content, "203.0.113.10");
        assert_eq!(a_and_txt[1].record_type, DnsRecordType::TXT);
        assert_eq!(a_and_txt[1].content, "hello world");

        let srv = parse_zone_records(&zone, "_minecraft._tcp.mc.example.com.");
        assert_eq!(srv.len(), 1);
        assert_eq!(srv[0].record_type, DnsRecordType::SRV);
        assert_eq!(srv[0].priority, 0);
        assert_eq!(srv[0].weight, 5);
        assert_eq!(srv[0].port, 25565);
        assert_eq!(srv[0].content, "mc.example.com");
        assert!(RecordKey::decode(&srv[0].id).is_ok());
    }
}
