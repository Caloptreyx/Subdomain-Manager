use super::{
    DnsProvider, DnsRecordInput, DnsRecordType, ProviderRecord, StoredRecord, http_client,
    validate_zone_id,
};
use tokio::sync::OnceCell;

const BASE: &str = "https://api.bunny.net";

pub struct BunnyProvider {
    client: &'static reqwest::Client,
    zone_id: String,
    key: String,
    zone_domain: OnceCell<String>,
}

impl BunnyProvider {
    pub fn new(zone_id: &str, key: &str) -> anyhow::Result<Self> {
        validate_zone_id("bunny", zone_id)?;
        if key.trim().is_empty() {
            return Err(anyhow::anyhow!("bunny: api key is empty"));
        }
        Ok(Self {
            client: http_client(),
            zone_id: zone_id.to_string(),
            key: key.to_string(),
            zone_domain: OnceCell::new(),
        })
    }

    fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        self.client
            .request(method, format!("{BASE}{path}"))
            .header("AccessKey", &self.key)
    }

    /// Fetches the zone, including its domain name and every record.
    async fn zone(&self) -> anyhow::Result<serde_json::Value> {
        let response = self
            .request(reqwest::Method::GET, &format!("/dnszone/{}", self.zone_id))
            .send()
            .await?;

        if !response.status().is_success() {
            return Err(Self::response_error(response).await);
        }

        Ok(response.json().await?)
    }

    /// Fetches and caches the zone's domain name (used for verify and relativizing names).
    async fn zone_domain(&self) -> anyhow::Result<String> {
        self.zone_domain
            .get_or_try_init(|| async { parse_zone_domain(&self.zone().await?) })
            .await
            .cloned()
    }

    /// Extracts the `Message` field from a failed Bunny response.
    async fn response_error(response: reqwest::Response) -> anyhow::Error {
        let status = response.status();
        let body: serde_json::Value = response.json().await.unwrap_or_default();

        let message = body["Message"].as_str().unwrap_or_default();

        anyhow::anyhow!(
            "bunny: {}",
            if message.is_empty() {
                format!("request failed with status {status}")
            } else {
                message.to_string()
            }
        )
    }
}

/// Bunny record type ids.
pub(crate) fn record_type_int(record_type: DnsRecordType) -> i64 {
    match record_type {
        DnsRecordType::A => 0,
        DnsRecordType::AAAA => 1,
        DnsRecordType::CNAME => 2,
        DnsRecordType::TXT => 3,
        DnsRecordType::SRV => 8,
    }
}

fn record_type_from_int(value: i64) -> Option<DnsRecordType> {
    match value {
        0 => Some(DnsRecordType::A),
        1 => Some(DnsRecordType::AAAA),
        2 => Some(DnsRecordType::CNAME),
        3 => Some(DnsRecordType::TXT),
        8 => Some(DnsRecordType::SRV),
        _ => None,
    }
}

/// Parses records matching any of `fqdns` from a Bunny `GET /dnszone/{zone}`
/// response.
pub(crate) fn parse_zone_records(
    zone: &serde_json::Value,
    fqdns: &[&str],
) -> anyhow::Result<Vec<ProviderRecord>> {
    let domain = parse_zone_domain(zone)?;
    let records = zone["Records"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("bunny: zone response missing Records"))?;

    let target_relatives: Vec<String> = fqdns
        .iter()
        .map(|fqdn| relative_name(fqdn, &domain))
        .collect();

    let mut out = Vec::new();
    for rec in records {
        let Some(id) = rec["Id"].as_i64() else {
            continue;
        };
        let Some(record_type) = rec["Type"].as_i64().and_then(record_type_from_int) else {
            continue;
        };
        let Some(rel_name) = rec["Name"].as_str() else {
            continue;
        };
        if !target_relatives
            .iter()
            .any(|target| target.eq_ignore_ascii_case(rel_name))
        {
            continue;
        }
        let fqdn = if rel_name.is_empty() {
            domain.clone()
        } else {
            format!("{rel_name}.{domain}")
        };
        let raw_value = rec["Value"].as_str().unwrap_or_default();
        let content = match record_type {
            DnsRecordType::CNAME | DnsRecordType::SRV => {
                raw_value.trim_end_matches('.').to_string()
            }
            _ => raw_value.to_string(),
        };
        out.push(ProviderRecord {
            id: id.to_string(),
            record_type,
            name: fqdn,
            content,
            priority: rec["Priority"].as_u64().unwrap_or(0) as u16,
            weight: rec["Weight"].as_u64().unwrap_or(0) as u16,
            port: rec["Port"].as_u64().unwrap_or(0) as u16,
            proxied: false,
        });
    }

    Ok(out)
}

fn parse_zone_domain(zone: &serde_json::Value) -> anyhow::Result<String> {
    zone["Domain"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| anyhow::anyhow!("bunny: zone response missing Domain"))
}

/// Whether a `GET /dnszone/{zone}` response has a record of any type named
/// `fqdn`. Bunny lists records with zone-relative names.
pub(crate) fn zone_has_name(zone: &serde_json::Value, fqdn: &str) -> anyhow::Result<bool> {
    let domain = parse_zone_domain(zone)?;
    let name = relative_name(fqdn, &domain);
    let records = zone["Records"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("bunny: zone response missing Records"))?;

    Ok(records.iter().any(|record| {
        record["Name"]
            .as_str()
            .is_some_and(|existing| existing.eq_ignore_ascii_case(&name))
    }))
}

/// Returns the first FQDN in `fqdns` that already has any record in `zone`.
pub(crate) fn zone_first_in_use(
    zone: &serde_json::Value,
    fqdns: &[&str],
) -> anyhow::Result<Option<String>> {
    let domain = parse_zone_domain(zone)?;
    let records = zone["Records"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("bunny: zone response missing Records"))?;

    for &fqdn in fqdns {
        let name = relative_name(fqdn, &domain);
        if records.iter().any(|record| {
            record["Name"]
                .as_str()
                .is_some_and(|existing| existing.eq_ignore_ascii_case(&name))
        }) {
            return Ok(Some(fqdn.to_string()));
        }
    }

    Ok(None)
}

/// Converts an FQDN into a Bunny zone-relative record name (case-insensitive,
/// ignoring trailing dots). The zone apex is represented by an empty name.
pub(crate) fn relative_name(fqdn: &str, zone_domain: &str) -> String {
    let fqdn = fqdn.trim_end_matches('.');
    let zone = zone_domain.trim_end_matches('.');

    if fqdn.eq_ignore_ascii_case(zone) {
        return String::new();
    }

    if !zone.is_empty() && fqdn.len() > zone.len() + 1 {
        let split_at = fqdn.len() - zone.len();
        let bytes = fqdn.as_bytes();
        if bytes[split_at..].eq_ignore_ascii_case(zone.as_bytes()) && bytes[split_at - 1] == b'.' {
            return fqdn[..split_at - 1].to_string();
        }
    }

    fqdn.to_string()
}

/// Request body for `PUT /dnszone/{zone}/records`. Split out so it can be
/// unit-tested without a network.
pub(crate) fn create_body(record: &DnsRecordInput, zone_domain: &str) -> serde_json::Value {
    // Bunny's "auto" ttl is 300
    let ttl = if record.ttl == 0 { 300 } else { record.ttl };

    serde_json::json!({
        "Type": record_type_int(record.record_type),
        "Name": relative_name(&record.name, zone_domain),
        "Value": record.content,
        "Ttl": ttl,
        "Priority": record.priority,
        "Weight": record.weight,
        "Port": record.port,
    })
}

#[async_trait::async_trait]
impl DnsProvider for BunnyProvider {
    async fn verify(&self) -> anyhow::Result<String> {
        self.zone_domain().await
    }

    async fn name_in_use(&self, fqdn: &str) -> anyhow::Result<bool> {
        let zone = self.zone().await?;
        if let Ok(domain) = parse_zone_domain(&zone) {
            let _ = self.zone_domain.set(domain);
        }
        zone_has_name(&zone, fqdn)
    }

    async fn names_in_use(&self, fqdns: &[&str]) -> anyhow::Result<Option<String>> {
        if fqdns.is_empty() {
            return Ok(None);
        }
        let zone = self.zone().await?;
        let domain = parse_zone_domain(&zone)?;
        let _ = self.zone_domain.set(domain);
        zone_first_in_use(&zone, fqdns)
    }

    async fn list_records(&self, fqdns: &[&str]) -> anyhow::Result<Vec<ProviderRecord>> {
        if fqdns.is_empty() {
            return Ok(Vec::new());
        }
        let zone = self.zone().await?;
        let domain = parse_zone_domain(&zone)?;
        let _ = self.zone_domain.set(domain);
        parse_zone_records(&zone, fqdns)
    }

    async fn create_record(&self, record: &DnsRecordInput) -> anyhow::Result<StoredRecord> {
        let zone_domain = self.zone_domain().await?;

        let response = self
            .request(
                reqwest::Method::PUT,
                &format!("/dnszone/{}/records", self.zone_id),
            )
            .json(&create_body(record, &zone_domain))
            .send()
            .await?;

        if !response.status().is_success() {
            return Err(Self::response_error(response).await);
        }

        let body: serde_json::Value = response.json().await?;
        let id = body["Id"]
            .as_i64()
            .ok_or_else(|| anyhow::anyhow!("bunny: create response missing record Id"))?;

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
                &format!("/dnszone/{}/records/{}", self.zone_id, urlencoding::encode(id)),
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

    #[test]
    fn constructor_validates_zone_id_and_key() {
        assert!(BunnyProvider::new("12345", "secret").is_ok());
        assert!(BunnyProvider::new("not-a-number", "secret").is_err());
        assert!(BunnyProvider::new("123/45", "secret").is_err());
        assert!(BunnyProvider::new("12345", "   ").is_err());
    }

    #[test]
    fn relative_name_strips_zone_case_insensitively_and_trims_dots() {
        assert_eq!(relative_name("mc.example.com", "example.com"), "mc");
        assert_eq!(relative_name("mc.example.com", "Example.com"), "mc");
        assert_eq!(relative_name("mc.EXAMPLE.com.", "example.com."), "mc");
        assert_eq!(
            relative_name("_minecraft._tcp.mc.example.com", "Example.COM"),
            "_minecraft._tcp.mc"
        );
    }

    #[test]
    fn relative_name_apex_is_empty() {
        assert_eq!(relative_name("example.com", "example.com"), "");
        assert_eq!(relative_name("Example.COM.", "example.com"), "");
    }

    #[test]
    fn relative_name_foreign_is_untouched() {
        assert_eq!(relative_name("mc.other.net", "example.com"), "mc.other.net");
        assert_eq!(
            relative_name("notexample.com", "example.com"),
            "notexample.com"
        );
    }

    #[test]
    fn zone_has_name_and_batched_check_match_case_insensitively() {
        let zone = serde_json::json!({
            "Domain": "Example.com",
            "Records": [
                { "Id": 1, "Type": 0, "Name": "status", "Value": "198.51.100.1" },
                { "Id": 2, "Type": 3, "Name": "Node1", "Value": "x" },
                { "Id": 3, "Type": 8, "Name": "_minecraft._tcp.play", "Value": "play.example.com" },
                { "Id": 4, "Type": 0, "Name": "", "Value": "198.51.100.2" },
            ],
        });
        assert!(zone_has_name(&zone, "status.example.com").unwrap());
        assert!(zone_has_name(&zone, "node1.EXAMPLE.com").unwrap());
        assert!(zone_has_name(&zone, "_minecraft._tcp.play.example.com").unwrap());
        assert!(!zone_has_name(&zone, "play.example.com").unwrap());
        assert!(!zone_has_name(&zone, "mc.example.com").unwrap());

        assert_eq!(
            zone_first_in_use(
                &zone,
                &["mc.example.com", "_minecraft._tcp.play.example.com"]
            )
            .unwrap(),
            Some("_minecraft._tcp.play.example.com".to_string())
        );
        assert_eq!(
            zone_first_in_use(&zone, &["mc.example.com", "play.example.com"]).unwrap(),
            None
        );

        let no_records = serde_json::json!({ "Domain": "example.com" });
        assert!(zone_has_name(&no_records, "mc.example.com").is_err());
    }

    #[test]
    fn create_body_maps_types_and_relative_name() {
        let record = DnsRecordInput {
            record_type: DnsRecordType::A,
            name: "mc.example.com".to_string(),
            content: "203.0.113.10".to_string(),
            ttl: 0,
            proxied: false,
            priority: 0,
            weight: 0,
            port: 0,
        };
        let body = create_body(&record, "Example.com");
        assert_eq!(body["Type"], 0);
        assert_eq!(body["Name"], "mc");
        assert_eq!(body["Value"], "203.0.113.10");
        assert_eq!(body["Ttl"], 300);
    }

    #[test]
    fn create_body_srv() {
        let record = DnsRecordInput {
            record_type: DnsRecordType::SRV,
            name: "_minecraft._tcp.mc.example.com".to_string(),
            content: "mc.example.com".to_string(),
            ttl: 600,
            proxied: false,
            priority: 10,
            weight: 5,
            port: 25565,
        };
        let body = create_body(&record, "example.com");
        assert_eq!(body["Type"], 8);
        assert_eq!(body["Name"], "_minecraft._tcp.mc");
        assert_eq!(body["Value"], "mc.example.com");
        assert_eq!(body["Ttl"], 600);
        assert_eq!(body["Priority"], 10);
        assert_eq!(body["Weight"], 5);
        assert_eq!(body["Port"], 25565);
    }

    #[test]
    fn parse_zone_records_filters_by_fqdns_and_maps_fields() {
        let zone = serde_json::json!({
            "Domain": "example.com",
            "Records": [
                { "Id": 10, "Type": 0, "Name": "mc", "Value": "203.0.113.10" },
                { "Id": 11, "Type": 8, "Name": "_minecraft._tcp.mc", "Value": "mc.example.com.", "Priority": 0, "Weight": 5, "Port": 25565 },
                { "Id": 12, "Type": 0, "Name": "other", "Value": "198.51.100.1" },
                { "Id": 13, "Type": 4, "Name": "mc", "Value": "mail.example.com" }
            ]
        });
        let records =
            parse_zone_records(&zone, &["mc.example.com", "_minecraft._tcp.mc.example.com"])
                .unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].id, "10");
        assert_eq!(records[0].record_type, DnsRecordType::A);
        assert_eq!(records[0].name, "mc.example.com");
        assert_eq!(records[1].id, "11");
        assert_eq!(records[1].record_type, DnsRecordType::SRV);
        assert_eq!(records[1].content, "mc.example.com");
        assert_eq!(records[1].port, 25565);
    }
}
