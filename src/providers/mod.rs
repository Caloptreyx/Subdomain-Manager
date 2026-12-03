mod bunny;
mod cloudflare;
mod powerdns;

use serde::{Deserialize, Serialize};
use std::{sync::LazyLock, time::Duration};
use utoipa::ToSchema;

static HTTP_CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("failed to build dns provider http client")
});

/// Shared HTTP client for all DNS provider calls (15s timeout, no redirects).
pub(crate) fn http_client() -> &'static reqwest::Client {
    &HTTP_CLIENT
}

/// DNS record types supported by every provider.
/// (variant names are literal DNS record type names)
#[allow(clippy::upper_case_acronyms)]
#[derive(ToSchema, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum DnsRecordType {
    A,
    AAAA,
    CNAME,
    TXT,
    SRV,
}

/// A fully-rendered DNS record ready to be sent to a provider.
/// `name` is always the FQDN; providers that want relative names strip the
/// zone suffix themselves. `ttl` of `0` means "provider auto".
#[derive(Debug, Clone)]
pub struct DnsRecordInput {
    pub record_type: DnsRecordType,
    pub name: String,
    /// Record value; for SRV this is the target host.
    pub content: String,
    pub ttl: u32,
    pub proxied: bool,
    pub priority: u16,
    pub weight: u16,
    pub port: u16,
}

/// A record as persisted in `subdomains.records` - enough to delete it again.
#[derive(ToSchema, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct StoredRecord {
    pub id: String,
    pub record_type: DnsRecordType,
    pub name: String,
    pub content: String,
}

/// A DNS record currently present at the remote provider, used for drift
/// detection and repair during DNS sync.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderRecord {
    pub id: String,
    pub record_type: DnsRecordType,
    pub name: String,
    /// Normalized value (for SRV, the target host without trailing dot).
    pub content: String,
    pub priority: u16,
    pub weight: u16,
    pub port: u16,
    pub proxied: bool,
}

#[async_trait::async_trait]
pub trait DnsProvider: Send + Sync {
    /// Whether this provider supports the `proxied` flag on A/AAAA/CNAME records.
    fn supports_proxy(&self) -> bool {
        false
    }
    /// Verifies the credentials and zone exist; returns the zone name.
    async fn verify(&self) -> anyhow::Result<String>;
    /// Whether the zone already has a record of any type named `fqdn`.
    /// Checked before creating, so the extension never adds records next to
    /// ones it did not create (and so never deletes those either).
    async fn name_in_use(&self, fqdn: &str) -> anyhow::Result<bool>;
    /// Batched check for whether any of `fqdns` already have records at the
    /// provider. Returns the first conflicting FQDN if any.
    async fn names_in_use(&self, fqdns: &[&str]) -> anyhow::Result<Option<String>> {
        for &fqdn in fqdns {
            if self.name_in_use(fqdn).await? {
                return Ok(Some(fqdn.to_string()));
            }
        }
        Ok(None)
    }
    /// Lists all managed-type records currently present at the provider for
    /// the given FQDNs.
    async fn list_records(&self, fqdns: &[&str]) -> anyhow::Result<Vec<ProviderRecord>>;
    async fn create_record(&self, record: &DnsRecordInput) -> anyhow::Result<StoredRecord>;
    /// Deleting a record that no longer exists (404) counts as success.
    async fn delete_record(&self, id: &str) -> anyhow::Result<()>;
}

/// Validates a single standard DNS hostname label (1-63 ASCII alnum/hyphen,
/// cannot start or end with `-`).
pub fn is_valid_dns_label(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= 63
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Validates a DNS domain/hostname (without trailing dot): 1-253 ASCII chars,
/// dot-separated valid DNS labels (no empty labels, spaces, wildcards, etc.).
pub fn is_valid_dns_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 253
        && name.is_ascii()
        && name.split('.').all(is_valid_dns_label)
}

/// Trims whitespace, strips at most one trailing dot, lowercases, and
/// validates the result as a DNS domain name.
pub fn normalize_and_validate_domain(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    let stripped = trimmed.strip_suffix('.').unwrap_or(trimmed);
    let normalized = stripped.to_ascii_lowercase();
    if !is_valid_dns_name(&normalized) {
        return Err("domain must be a valid DNS domain name");
    }
    Ok(normalized)
}

/// Returns true if `domain` equals `zone_name` or is a subdomain of it
/// (case-insensitive, ignoring trailing dots).
pub fn domain_in_zone(domain: &str, zone_name: &str) -> bool {
    let domain = domain.trim().trim_end_matches('.');
    let zone = zone_name.trim().trim_end_matches('.');
    if domain.is_empty() || zone.is_empty() {
        return false;
    }
    if domain.eq_ignore_ascii_case(zone) {
        return true;
    }
    domain.len() > zone.len() + 1
        && domain.as_bytes()[domain.len() - zone.len()..].eq_ignore_ascii_case(zone.as_bytes())
        && domain.as_bytes()[domain.len() - zone.len() - 1] == b'.'
}

/// Strictly validates `zone_id` for the specified provider.
pub fn validate_zone_id(provider: &str, zone_id: &str) -> anyhow::Result<()> {
    match provider {
        "bunny" => {
            if !zone_id.is_empty()
                && zone_id.bytes().all(|b| b.is_ascii_digit())
                && zone_id.parse::<u64>().is_ok()
            {
                Ok(())
            } else {
                Err(anyhow::anyhow!(
                    "bunny: zone_id must be a numeric DNS zone ID"
                ))
            }
        }
        "cloudflare" => {
            if zone_id.len() == 32 && zone_id.bytes().all(|b| b.is_ascii_hexdigit()) {
                Ok(())
            } else {
                Err(anyhow::anyhow!(
                    "cloudflare: zone_id must be a 32-character hexadecimal ID"
                ))
            }
        }
        "powerdns" => {
            let trimmed = zone_id.strip_suffix('.').unwrap_or(zone_id);
            if zone_id.contains('/')
                || zone_id.contains('?')
                || zone_id.contains('#')
                || zone_id.contains("..")
                || zone_id.chars().any(char::is_whitespace)
                || !is_valid_dns_name(trimmed)
            {
                Err(anyhow::anyhow!(
                    "powerdns: zone must be a valid DNS zone name"
                ))
            } else {
                Ok(())
            }
        }
        _ => Err(anyhow::anyhow!("unknown dns provider `{provider}`")),
    }
}

pub fn build(
    provider: &str,
    zone_id: &str,
    credential: &str,
) -> anyhow::Result<Box<dyn DnsProvider>> {
    validate_zone_id(provider, zone_id)?;

    match provider {
        "cloudflare" => Ok(Box::new(cloudflare::CloudflareProvider::new(
            zone_id, credential,
        )?)),
        "bunny" => Ok(Box::new(bunny::BunnyProvider::new(zone_id, credential)?)),
        "powerdns" => Ok(Box::new(powerdns::PowerDnsProvider::new(
            zone_id, credential,
        )?)),
        _ => Err(anyhow::anyhow!("unknown dns provider `{provider}`")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_zone_id_bunny() {
        assert!(validate_zone_id("bunny", "123456").is_ok());
        assert!(validate_zone_id("bunny", "0").is_ok());
        assert!(validate_zone_id("bunny", "").is_err());
        assert!(validate_zone_id("bunny", "123/records").is_err());
        assert!(validate_zone_id("bunny", "+123").is_err());
        assert!(validate_zone_id("bunny", "123abc").is_err());
        assert!(validate_zone_id("bunny", "9999999999999999999999999999").is_err());
    }

    #[test]
    fn validate_zone_id_cloudflare() {
        assert!(validate_zone_id("cloudflare", "0123456789abcdef0123456789ABCDEF").is_ok());
        assert!(validate_zone_id("cloudflare", "0123456789abcdef").is_err());
        assert!(validate_zone_id("cloudflare", "0123456789abcdef0123456789abcdeg").is_err());
        assert!(validate_zone_id("cloudflare", "0123456789abcdef0123456789abcd/x").is_err());
        assert!(validate_zone_id("cloudflare", "").is_err());
    }

    #[test]
    fn validate_zone_id_powerdns() {
        assert!(validate_zone_id("powerdns", "example.com").is_ok());
        assert!(validate_zone_id("powerdns", "example.com.").is_ok());
        assert!(validate_zone_id("powerdns", "sub.example.com").is_ok());
        assert!(validate_zone_id("powerdns", "1.168.192.in-addr.arpa.").is_ok());
        assert!(validate_zone_id("powerdns", "").is_err());
        assert!(validate_zone_id("powerdns", "..").is_err());
        assert!(validate_zone_id("powerdns", "example..com").is_err());
        assert!(validate_zone_id("powerdns", "example.com/../../other").is_err());
        assert!(validate_zone_id("powerdns", "example.com?foo=bar").is_err());
        assert!(validate_zone_id("powerdns", "example.com#frag").is_err());
        assert!(validate_zone_id("powerdns", "example .com").is_err());
        assert!(validate_zone_id("powerdns", "*.example.com").is_err());
    }

    #[test]
    fn normalize_and_validate_domain_rejects_bad_inputs() {
        assert_eq!(
            normalize_and_validate_domain("  Example.COM. ").unwrap(),
            "example.com"
        );
        assert_eq!(
            normalize_and_validate_domain("play.example.com").unwrap(),
            "play.example.com"
        );
        for bad in [
            "",
            "   ",
            "...",
            ".example.com",
            "example.com..",
            "foo bar",
            "*.example.com",
            "-bad.example.com",
            "bad-.example.com",
            &"a".repeat(254),
        ] {
            assert!(
                normalize_and_validate_domain(bad).is_err(),
                "{bad:?} should be rejected"
            );
        }
    }

    #[test]
    fn domain_in_zone_checks_exact_and_subdomains() {
        assert!(domain_in_zone("example.com", "example.com"));
        assert!(domain_in_zone("Example.COM.", "example.com."));
        assert!(domain_in_zone("play.example.com", "example.com"));
        assert!(domain_in_zone("a.b.example.com", "EXAMPLE.COM"));
        assert!(!domain_in_zone("notexample.com", "example.com"));
        assert!(!domain_in_zone("example.org", "example.com"));
        assert!(!domain_in_zone("", "example.com"));
    }
}
