use super::{
    DnsProvider, DnsRecordInput, DnsRecordType, ProviderRecord, StoredRecord, http_client,
    validate_zone_id,
};

const BASE: &str = "https://api.cloudflare.com/client/v4";

/// Minimum explicit TTL accepted on non-Enterprise Cloudflare zones.
const MIN_EXPLICIT_TTL: u32 = 60;
/// Maximum explicit TTL accepted by Cloudflare.
const MAX_EXPLICIT_TTL: u32 = 86_400;

pub struct CloudflareProvider {
    client: &'static reqwest::Client,
    zone_id: String,
    token: String,
}

impl CloudflareProvider {
    pub fn new(zone_id: &str, token: &str) -> anyhow::Result<Self> {
        validate_zone_id("cloudflare", zone_id)?;
        if token.trim().is_empty() {
            return Err(anyhow::anyhow!("cloudflare: api token is empty"));
        }
        Ok(Self {
            client: http_client(),
            zone_id: zone_id.to_string(),
            token: token.to_string(),
        })
    }

    fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        self.client
            .request(method, format!("{BASE}{path}"))
            .bearer_auth(&self.token)
    }

    /// Extracts the `errors[].message` list from a failed Cloudflare response.
    async fn response_error(response: reqwest::Response) -> anyhow::Error {
        let status = response.status();
        let body: serde_json::Value = response.json().await.unwrap_or_default();

        let messages = body["errors"]
            .as_array()
            .map(|errors| {
                errors
                    .iter()
                    .filter_map(|e| e["message"].as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();

        anyhow::anyhow!(
            "cloudflare: {}",
            if messages.is_empty() {
                format!("request failed with status {status}")
            } else {
                messages
            }
        )
    }
}

/// Normalizes TTL for Cloudflare: `0` maps to `1` ("auto"); any explicit TTL
/// is clamped into Cloudflare's valid `60..=86400` range.
pub(crate) fn normalize_ttl(ttl: u32) -> u32 {
    if ttl == 0 {
        1
    } else {
        ttl.clamp(MIN_EXPLICIT_TTL, MAX_EXPLICIT_TTL)
    }
}

/// Formats TXT content for Cloudflare: strings longer than 255 bytes are split
/// into quoted `<=255`-byte character-strings separated by spaces.
pub(crate) fn format_txt_content(value: &str) -> String {
    if value.len() <= 255 {
        return value.to_string();
    }

    let mut chunks = Vec::new();
    let mut chunk = String::new();
    for c in value.chars() {
        if chunk.len() + c.len_utf8() > 255 {
            chunks.push(std::mem::take(&mut chunk));
        }
        chunk.push(c);
    }
    if !chunk.is_empty() {
        chunks.push(chunk);
    }

    chunks
        .iter()
        .map(|chunk| format!("\"{}\"", chunk.replace('\\', "\\\\").replace('"', "\\\"")))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Request body for `POST /zones/{zone}/dns_records`. Split out so it can be
/// unit-tested without a network.
pub(crate) fn create_body(record: &DnsRecordInput) -> serde_json::Value {
    let ttl = normalize_ttl(record.ttl);

    match record.record_type {
        DnsRecordType::SRV => serde_json::json!({
            "type": "SRV",
            "name": record.name,
            "ttl": ttl,
            "data": {
                "priority": record.priority,
                "weight": record.weight,
                "port": record.port,
                "target": record.content,
            },
        }),
        record_type => {
            let content = if record_type == DnsRecordType::TXT {
                format_txt_content(&record.content)
            } else {
                record.content.clone()
            };
            // `proxied` is only valid for A/AAAA/CNAME; sending it for TXT errors out
            let mut body = serde_json::json!({
                "type": format!("{record_type:?}"),
                "name": record.name,
                "content": content,
                "ttl": ttl,
            });
            if matches!(
                record_type,
                DnsRecordType::A | DnsRecordType::AAAA | DnsRecordType::CNAME
            ) {
                body["proxied"] = serde_json::Value::Bool(record.proxied);
            }
            body
        }
    }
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

/// Parses a Cloudflare `GET /zones/{zone}/dns_records` response body into
/// normalized `ProviderRecord` entries.
pub(crate) fn parse_list_response(body: &serde_json::Value) -> anyhow::Result<Vec<ProviderRecord>> {
    let records = body["result"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("cloudflare: list response missing result"))?;

    let mut out = Vec::with_capacity(records.len());
    for rec in records {
        let Some(id) = rec["id"].as_str() else {
            continue;
        };
        let Some(record_type) = rec["type"].as_str().and_then(parse_record_type) else {
            continue;
        };
        let Some(name) = rec["name"].as_str() else {
            continue;
        };
        let name = name.trim_end_matches('.').to_string();

        match record_type {
            DnsRecordType::SRV => {
                let data = &rec["data"];
                let priority = data["priority"]
                    .as_u64()
                    .or_else(|| rec["priority"].as_u64())
                    .unwrap_or(0) as u16;
                let weight = data["weight"].as_u64().unwrap_or(0) as u16;
                let port = data["port"].as_u64().unwrap_or(0) as u16;
                let target = data["target"]
                    .as_str()
                    .unwrap_or_default()
                    .trim_end_matches('.')
                    .to_string();
                out.push(ProviderRecord {
                    id: id.to_string(),
                    record_type,
                    name,
                    content: target,
                    priority,
                    weight,
                    port,
                    proxied: false,
                });
            }
            DnsRecordType::CNAME => {
                let content = rec["content"]
                    .as_str()
                    .unwrap_or_default()
                    .trim_end_matches('.')
                    .to_string();
                out.push(ProviderRecord {
                    id: id.to_string(),
                    record_type,
                    name,
                    content,
                    priority: 0,
                    weight: 0,
                    port: 0,
                    proxied: rec["proxied"].as_bool().unwrap_or(false),
                });
            }
            DnsRecordType::A | DnsRecordType::AAAA | DnsRecordType::TXT => {
                let content = rec["content"].as_str().unwrap_or_default().to_string();
                out.push(ProviderRecord {
                    id: id.to_string(),
                    record_type,
                    name,
                    content,
                    priority: 0,
                    weight: 0,
                    port: 0,
                    proxied: rec["proxied"].as_bool().unwrap_or(false),
                });
            }
        }
    }

    Ok(out)
}

#[async_trait::async_trait]
impl DnsProvider for CloudflareProvider {
    fn supports_proxy(&self) -> bool {
        true
    }

    async fn verify(&self) -> anyhow::Result<String> {
        let response = self
            .request(reqwest::Method::GET, &format!("/zones/{}", self.zone_id))
            .send()
            .await?;

        if !response.status().is_success() {
            return Err(Self::response_error(response).await);
        }

        let body: serde_json::Value = response.json().await?;
        body["result"]["name"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| anyhow::anyhow!("cloudflare: zone response missing name"))
    }

    async fn name_in_use(&self, fqdn: &str) -> anyhow::Result<bool> {
        // `name` is an exact match on the full record name
        let response = self
            .request(
                reqwest::Method::GET,
                &format!("/zones/{}/dns_records", self.zone_id),
            )
            .query(&[("name", fqdn), ("per_page", "5")])
            .send()
            .await?;

        if !response.status().is_success() {
            return Err(Self::response_error(response).await);
        }

        let body: serde_json::Value = response.json().await?;
        let records = body["result"]
            .as_array()
            .ok_or_else(|| anyhow::anyhow!("cloudflare: list response missing result"))?;
        Ok(!records.is_empty())
    }

    async fn list_records(&self, fqdns: &[&str]) -> anyhow::Result<Vec<ProviderRecord>> {
        let mut results = Vec::new();
        let mut seen_names: Vec<&str> = Vec::with_capacity(fqdns.len());
        for &fqdn in fqdns {
            if seen_names.iter().any(|existing| existing.eq_ignore_ascii_case(fqdn)) {
                continue;
            }
            seen_names.push(fqdn);

            let response = self
                .request(
                    reqwest::Method::GET,
                    &format!("/zones/{}/dns_records", self.zone_id),
                )
                .query(&[("name", fqdn), ("per_page", "100")])
                .send()
                .await?;

            if !response.status().is_success() {
                return Err(Self::response_error(response).await);
            }

            let body: serde_json::Value = response.json().await?;
            results.extend(parse_list_response(&body)?);
        }
        Ok(results)
    }

    async fn create_record(&self, record: &DnsRecordInput) -> anyhow::Result<StoredRecord> {
        let response = self
            .request(
                reqwest::Method::POST,
                &format!("/zones/{}/dns_records", self.zone_id),
            )
            .json(&create_body(record))
            .send()
            .await?;

        if !response.status().is_success() {
            return Err(Self::response_error(response).await);
        }

        let body: serde_json::Value = response.json().await?;
        let id = body["result"]["id"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("cloudflare: create response missing record id"))?;

        Ok(StoredRecord {
            id: id.to_string(),
            record_type: record.record_type,
            name: record.name.clone(),
            content: record.content.clone(),
        })
    }

    async fn delete_record(&self, id: &str) -> anyhow::Result<()> {
        let response = self
            .request(
                reqwest::Method::DELETE,
                &format!(
                    "/zones/{}/dns_records/{}",
                    self.zone_id,
                    urlencoding::encode(id)
                ),
            )
            .send()
            .await?;

        if response.status() == reqwest::StatusCode::NOT_FOUND || response.status().is_success() {
            return Ok(());
        }

        Err(Self::response_error(response).await)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(record_type: DnsRecordType) -> DnsRecordInput {
        DnsRecordInput {
            record_type,
            name: "mc.example.com".to_string(),
            content: "203.0.113.10".to_string(),
            ttl: 0,
            proxied: true,
            priority: 0,
            weight: 5,
            port: 25565,
        }
    }

    #[test]
    fn constructor_validates_zone_id_and_token() {
        assert!(CloudflareProvider::new("0123456789abcdef0123456789abcdef", "tok").is_ok());
        assert!(CloudflareProvider::new("short", "tok").is_err());
        assert!(CloudflareProvider::new("0123456789abcdef0123456789abcdef", "  ").is_err());
    }

    #[test]
    fn create_body_a_auto_ttl_and_proxy() {
        let body = create_body(&record(DnsRecordType::A));
        assert_eq!(body["type"], "A");
        assert_eq!(body["name"], "mc.example.com");
        assert_eq!(body["content"], "203.0.113.10");
        assert_eq!(body["ttl"], 1);
        assert_eq!(body["proxied"], true);
    }

    #[test]
    fn create_body_txt_omits_proxied_and_splits_long_content() {
        let body = create_body(&record(DnsRecordType::TXT));
        assert_eq!(body["type"], "TXT");
        assert_eq!(body["ttl"], 1);
        assert!(body.get("proxied").is_none());
        assert_eq!(body["content"], "203.0.113.10");

        let mut long = record(DnsRecordType::TXT);
        long.content = "a".repeat(300);
        let long_body = create_body(&long);
        assert_eq!(
            long_body["content"],
            format!("\"{}\" \"{}\"", "a".repeat(255), "a".repeat(45))
        );
    }

    #[test]
    fn format_txt_content_escapes_quotes_and_respects_utf8_boundaries() {
        let mut s = "x".repeat(254);
        s.push('é'); // 2 bytes -> overflows 255, must go to next chunk cleanly
        s.push('"');
        let formatted = format_txt_content(&s);
        assert_eq!(formatted, format!("\"{}\" \"é\\\"\"", "x".repeat(254)));
    }

    #[test]
    fn normalize_ttl_clamps_explicit_values() {
        assert_eq!(normalize_ttl(0), 1);
        assert_eq!(normalize_ttl(1), 60);
        assert_eq!(normalize_ttl(30), 60);
        assert_eq!(normalize_ttl(60), 60);
        assert_eq!(normalize_ttl(120), 120);
        assert_eq!(normalize_ttl(100_000), 86_400);
    }

    #[test]
    fn create_body_explicit_ttl() {
        let mut r = record(DnsRecordType::CNAME);
        r.ttl = 120;
        r.content = "target.example.com".to_string();
        let body = create_body(&r);
        assert_eq!(body["ttl"], 120);
        assert_eq!(body["proxied"], true);
    }

    #[test]
    fn create_body_srv_uses_data_object() {
        let mut r = record(DnsRecordType::SRV);
        r.name = "_minecraft._tcp.mc.example.com".to_string();
        r.content = "mc.example.com".to_string();
        r.priority = 10;
        let body = create_body(&r);
        assert_eq!(body["type"], "SRV");
        assert_eq!(body["name"], "_minecraft._tcp.mc.example.com");
        assert_eq!(body["data"]["priority"], 10);
        assert_eq!(body["data"]["weight"], 5);
        assert_eq!(body["data"]["port"], 25565);
        assert_eq!(body["data"]["target"], "mc.example.com");
        assert!(body.get("content").is_none());
        assert!(body.get("proxied").is_none());
    }

    #[test]
    fn parse_list_response_parses_supported_records_and_skips_others() {
        let body = serde_json::json!({
            "result": [
                { "id": "r1", "type": "A", "name": "mc.example.com", "content": "203.0.113.10", "proxied": true },
                {
                    "id": "r2",
                    "type": "SRV",
                    "name": "_minecraft._tcp.mc.example.com.",
                    "data": { "priority": 0, "weight": 5, "port": 25565, "target": "mc.example.com." }
                },
                { "id": "r3", "type": "MX", "name": "mc.example.com", "content": "mail.example.com" },
                { "id": "r4", "type": "CNAME", "name": "play.example.com", "content": "node1.example.net.", "proxied": false }
            ]
        });
        let records = parse_list_response(&body).unwrap();
        assert_eq!(records.len(), 3);
        assert_eq!(records[0].id, "r1");
        assert_eq!(records[0].record_type, DnsRecordType::A);
        assert!(records[0].proxied);
        assert_eq!(records[1].record_type, DnsRecordType::SRV);
        assert_eq!(records[1].name, "_minecraft._tcp.mc.example.com");
        assert_eq!(records[1].content, "mc.example.com");
        assert_eq!(records[1].port, 25565);
        assert_eq!(records[1].weight, 5);
        assert_eq!(records[2].record_type, DnsRecordType::CNAME);
        assert_eq!(records[2].content, "node1.example.net");
    }
}
