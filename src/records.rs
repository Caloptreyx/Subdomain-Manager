use crate::{
    providers::{DnsRecordInput, DnsRecordType, is_valid_dns_name},
    settings::RecordTemplate,
};
use shared::models::node_allocation::NodeAllocation;
use sqlx::types::ipnetwork::IpNetwork;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// Values available to `{placeholder}` expansion in record templates.
pub struct Vars {
    /// Subdomain label, e.g. `mc`.
    pub name: String,
    /// Zone domain, e.g. `example.com`.
    pub domain: String,
    /// Resolved allocation target (ip or hostname).
    pub ip: String,
    /// Allocation port.
    pub port: i32,
    /// Server uuid.
    pub server: uuid::Uuid,
    /// Server name.
    pub server_name: String,
}

impl Vars {
    pub fn fqdn(&self) -> String {
        format!("{}.{}", self.name, self.domain)
    }
}

/// Expands `{name}`, `{domain}`, `{fqdn}`, `{ip}`, `{port}`, `{server}` and
/// `{server_name}` placeholders in a single pass so substituted values cannot
/// trigger nested placeholder expansion.
pub fn render(template: &str, vars: &Vars) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;

    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 1..];
        if let Some(close) = after_open.find('}') {
            let token = &after_open[..close];
            let replacement = match token {
                "fqdn" => Some(vars.fqdn()),
                "name" => Some(vars.name.clone()),
                "domain" => Some(vars.domain.clone()),
                "ip" => Some(vars.ip.clone()),
                "port" => Some(vars.port.to_string()),
                "server" => Some(vars.server.to_string()),
                "server_name" => Some(vars.server_name.clone()),
                _ => None,
            };
            if let Some(value) = replacement {
                out.push_str(&value);
                rest = &after_open[close + 1..];
                continue;
            }
        }
        out.push('{');
        rest = after_open;
    }

    out.push_str(rest);
    out
}

/// What an `address` record should point at for a given allocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Ipv4(Ipv4Addr),
    Ipv6(Ipv6Addr),
    Hostname(String),
}

impl Target {
    pub fn record_type(&self) -> DnsRecordType {
        match self {
            Target::Ipv4(_) => DnsRecordType::A,
            Target::Ipv6(_) => DnsRecordType::AAAA,
            Target::Hostname(_) => DnsRecordType::CNAME,
        }
    }

    pub fn content(&self) -> String {
        match self {
            Target::Ipv4(ip) => ip.to_string(),
            Target::Ipv6(ip) => ip.to_string(),
            Target::Hostname(host) => host.clone(),
        }
    }
}

fn bad_target(message: &'static str) -> anyhow::Error {
    shared::response::DisplayError::new(message)
        .with_status(axum::http::StatusCode::BAD_REQUEST)
        .into()
}

/// Resolves the DNS target for an allocation: `ip_alias` (trimmed, optional
/// `[...]` stripped for IPv6, trailing dot stripped) wins over the raw `ip`.
/// IPs become A/AAAA records; validated DNS hostnames become CNAMEs.
/// Unspecified IPs (`0.0.0.0`, `::`) and malformed hostnames are rejected.
pub fn resolve_target(allocation: &NodeAllocation) -> Result<Target, anyhow::Error> {
    resolve_target_parts(allocation.ip, allocation.ip_alias.as_deref())
}

fn resolve_target_parts(ip: IpNetwork, ip_alias: Option<&str>) -> Result<Target, anyhow::Error> {
    if let Some(raw_alias) = ip_alias.map(str::trim).filter(|alias| !alias.is_empty()) {
        // Optional RFC 3986 brackets around an IPv6 literal, e.g. `[2001:db8::1]`.
        if let Some(bracketed) = raw_alias
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
        {
            let ipv6 = bracketed
                .parse::<Ipv6Addr>()
                .map_err(|_| bad_target("allocation ip alias is not a valid ipv6 address"))?;
            if ipv6.is_unspecified() {
                return Err(bad_target("allocation has no public address"));
            }
            return Ok(Target::Ipv6(ipv6));
        }

        let alias = raw_alias.strip_suffix('.').unwrap_or(raw_alias);
        if alias.is_empty() {
            return Err(bad_target("allocation ip alias is not a valid address or hostname"));
        }

        if let Ok(ipv4) = alias.parse::<Ipv4Addr>() {
            if ipv4.is_unspecified() {
                return Err(bad_target("allocation has no public address"));
            }
            return Ok(Target::Ipv4(ipv4));
        }
        if let Ok(ipv6) = alias.parse::<Ipv6Addr>() {
            if ipv6.is_unspecified() {
                return Err(bad_target("allocation has no public address"));
            }
            return Ok(Target::Ipv6(ipv6));
        }
        if !is_valid_dns_name(alias) {
            return Err(bad_target(
                "allocation ip alias is not a valid address or hostname",
            ));
        }
        return Ok(Target::Hostname(alias.to_string()));
    }

    match ip.ip() {
        IpAddr::V4(ipv4) if !ipv4.is_unspecified() => Ok(Target::Ipv4(ipv4)),
        IpAddr::V6(ipv6) if !ipv6.is_unspecified() => Ok(Target::Ipv6(ipv6)),
        _ => Err(bad_target("allocation has no public address")),
    }
}

/// Joins a rendered (possibly already qualified) record name onto the zone
/// domain into an FQDN (case-insensitive suffix matching).
fn fqdn_name(rendered: &str, domain: &str) -> String {
    let rendered = rendered.trim_end_matches('.');
    let domain = domain.trim_end_matches('.');

    if rendered.is_empty() || rendered == "@" {
        domain.to_string()
    } else if rendered.eq_ignore_ascii_case(domain) {
        rendered.to_string()
    } else if !domain.is_empty() && rendered.len() > domain.len() + 1 {
        let split_at = rendered.len() - domain.len();
        let bytes = rendered.as_bytes();
        if bytes[split_at..].eq_ignore_ascii_case(domain.as_bytes()) && bytes[split_at - 1] == b'.'
        {
            rendered.to_string()
        } else {
            format!("{rendered}.{domain}")
        }
    } else {
        format!("{rendered}.{domain}")
    }
}

fn validate_rendered_fqdn(fqdn: &str) -> Result<(), anyhow::Error> {
    let trimmed = fqdn.trim_end_matches('.');
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        anyhow::bail!("rendered record name `{fqdn}` is invalid");
    }
    if trimmed.len() > 253 {
        anyhow::bail!("rendered record name `{fqdn}` exceeds the 253-character DNS limit");
    }
    if trimmed.split('.').any(|label| label.is_empty() || label.len() > 63) {
        anyhow::bail!("rendered record name `{fqdn}` has an invalid DNS label");
    }
    Ok(())
}

/// Renders record templates into provider-ready inputs for the given target.
pub fn render_records(
    templates: &[RecordTemplate],
    vars: &Vars,
    target: &Target,
) -> Result<Vec<DnsRecordInput>, anyhow::Error> {
    let mut records = Vec::with_capacity(templates.len());

    for template in templates {
        let record = match template {
            RecordTemplate::Address { name, proxied, ttl } => {
                let rendered_name = render(name, vars);
                if rendered_name.trim().is_empty() || rendered_name.chars().any(char::is_whitespace)
                {
                    anyhow::bail!("address record template produced an invalid name");
                }
                let fqdn = fqdn_name(&rendered_name, &vars.domain);
                validate_rendered_fqdn(&fqdn)?;
                DnsRecordInput {
                    record_type: target.record_type(),
                    name: fqdn,
                    content: target.content(),
                    ttl: *ttl,
                    proxied: *proxied,
                    priority: 0,
                    weight: 0,
                    port: 0,
                }
            }
            RecordTemplate::Srv {
                service,
                protocol,
                priority,
                weight,
                ttl,
            } => {
                let port = u16::try_from(vars.port)
                    .ok()
                    .filter(|&port| port >= 1)
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "allocation port {} is outside the valid range 1-65535",
                            vars.port
                        )
                    })?;
                let fqdn = format!("{service}.{protocol}.{}", vars.fqdn());
                validate_rendered_fqdn(&fqdn)?;
                // RFC 2782: SRV targets must not point at a CNAME; when the
                // allocation resolves to a hostname alias, point SRV directly
                // at that host instead of `{name}.{domain}`.
                let srv_target = match target {
                    Target::Hostname(host) => host.clone(),
                    Target::Ipv4(_) | Target::Ipv6(_) => vars.fqdn(),
                };
                validate_rendered_fqdn(&srv_target)?;
                DnsRecordInput {
                    record_type: DnsRecordType::SRV,
                    name: fqdn,
                    content: srv_target,
                    ttl: *ttl,
                    proxied: false,
                    priority: *priority,
                    weight: *weight,
                    port,
                }
            }
            RecordTemplate::Custom {
                record_type,
                name,
                content,
                ttl,
            } => {
                if *record_type == DnsRecordType::SRV {
                    anyhow::bail!(
                        "custom records cannot be of type SRV; use the `srv` template kind"
                    );
                }
                let rendered_name = render(name, vars);
                if rendered_name.trim().is_empty() || rendered_name.chars().any(char::is_whitespace)
                {
                    anyhow::bail!("custom record template produced an invalid name");
                }
                let fqdn = fqdn_name(&rendered_name, &vars.domain);
                validate_rendered_fqdn(&fqdn)?;
                DnsRecordInput {
                    record_type: *record_type,
                    name: fqdn,
                    content: render(content, vars),
                    ttl: *ttl,
                    proxied: false,
                    priority: 0,
                    weight: 0,
                    port: 0,
                }
            }
        };
        records.push(record);
    }

    Ok(records)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars() -> Vars {
        Vars {
            name: "mc".to_string(),
            domain: "example.com".to_string(),
            ip: "203.0.113.10".to_string(),
            port: 25565,
            server: uuid::Uuid::nil(),
            server_name: "My Server".to_string(),
        }
    }

    fn allocation(ip: &str) -> IpNetwork {
        ip.parse::<IpNetwork>().unwrap()
    }

    #[test]
    fn render_expands_all_placeholders() {
        let rendered = render(
            "{name}.{domain} {fqdn} {ip} {port} {server} {server_name}",
            &vars(),
        );
        assert_eq!(
            rendered,
            format!(
                "mc.example.com mc.example.com 203.0.113.10 25565 {} My Server",
                uuid::Uuid::nil()
            )
        );
    }

    #[test]
    fn render_is_single_pass_and_prevents_nested_expansion() {
        let mut v = vars();
        v.server_name = "{ip}-{domain}-{fqdn}".to_string();
        assert_eq!(
            render("srv={server_name} ip={ip}", &v),
            "srv={ip}-{domain}-{fqdn} ip=203.0.113.10"
        );
        assert_eq!(render("{{name}}", &v), "{mc}");
    }

    #[test]
    fn render_leaves_unknown_placeholders() {
        assert_eq!(render("{unknown}", &vars()), "{unknown}");
    }

    #[test]
    fn resolve_target_plain_ipv4() {
        let target = resolve_target_parts(allocation("203.0.113.10/32"), None).unwrap();
        assert_eq!(target, Target::Ipv4("203.0.113.10".parse().unwrap()));
    }

    #[test]
    fn resolve_target_plain_ipv6() {
        let target = resolve_target_parts(allocation("2001:db8::1/128"), None).unwrap();
        assert_eq!(target, Target::Ipv6("2001:db8::1".parse().unwrap()));
    }

    #[test]
    fn resolve_target_bracketed_ipv6_alias() {
        let target =
            resolve_target_parts(allocation("203.0.113.10/32"), Some(" [2001:db8::1] ")).unwrap();
        assert_eq!(target, Target::Ipv6("2001:db8::1".parse().unwrap()));
        assert!(resolve_target_parts(allocation("203.0.113.10/32"), Some("[::]")).is_err());
        assert!(resolve_target_parts(allocation("203.0.113.10/32"), Some("[not-v6]")).is_err());
    }

    #[test]
    fn resolve_target_rejects_unspecified_alias_and_invalid_hostnames() {
        for bad in [
            "0.0.0.0",
            "::",
            "[::]",
            "http://node.example.com",
            "node.example.com:25565",
            "bad host.example.com",
            "*.example.com",
            "...",
            "bad..example.com",
        ] {
            assert!(
                resolve_target_parts(allocation("203.0.113.10/32"), Some(bad)).is_err(),
                "{bad} should be rejected"
            );
        }
    }

    #[test]
    fn resolve_target_alias_hostname() {
        let target =
            resolve_target_parts(allocation("203.0.113.10/32"), Some(" node.example.com. "))
                .unwrap();
        assert_eq!(target, Target::Hostname("node.example.com".to_string()));
    }

    #[test]
    fn resolve_target_alias_ip_wins_over_ip() {
        let target =
            resolve_target_parts(allocation("203.0.113.10/32"), Some("198.51.100.5")).unwrap();
        assert_eq!(target, Target::Ipv4("198.51.100.5".parse().unwrap()));
    }

    #[test]
    fn resolve_target_unspecified_ip_errors() {
        let err = resolve_target_parts(allocation("0.0.0.0/32"), None).unwrap_err();
        assert!(err.to_string().contains("no public address"));
    }

    #[test]
    fn resolve_target_unspecified_ip_with_alias_uses_alias() {
        let target =
            resolve_target_parts(allocation("0.0.0.0/32"), Some("node.example.com")).unwrap();
        assert_eq!(target, Target::Hostname("node.example.com".to_string()));
    }

    #[test]
    fn render_records_address_follows_target_type() {
        let templates = [RecordTemplate::Address {
            name: "{name}".to_string(),
            proxied: true,
            ttl: 0,
        }];
        let records = render_records(
            &templates,
            &vars(),
            &Target::Hostname("node.example.com".to_string()),
        )
        .unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].record_type, DnsRecordType::CNAME);
        assert_eq!(records[0].name, "mc.example.com");
        assert_eq!(records[0].content, "node.example.com");
        assert!(records[0].proxied);
    }

    #[test]
    fn render_records_srv_points_at_fqdn_for_ip_and_directly_at_hostname_for_cname() {
        let templates = [RecordTemplate::Srv {
            service: "_minecraft".to_string(),
            protocol: "_tcp".to_string(),
            priority: 0,
            weight: 5,
            ttl: 0,
        }];

        let ip_records = render_records(
            &templates,
            &vars(),
            &Target::Ipv4("203.0.113.10".parse().unwrap()),
        )
        .unwrap();
        assert_eq!(ip_records[0].record_type, DnsRecordType::SRV);
        assert_eq!(ip_records[0].name, "_minecraft._tcp.mc.example.com");
        assert_eq!(ip_records[0].content, "mc.example.com");
        assert_eq!(ip_records[0].port, 25565);
        assert_eq!(ip_records[0].weight, 5);

        // RFC 2782: SRV must point directly at hostname target rather than CNAME
        let host_records = render_records(
            &templates,
            &vars(),
            &Target::Hostname("node1.example.net".to_string()),
        )
        .unwrap();
        assert_eq!(host_records[0].name, "_minecraft._tcp.mc.example.com");
        assert_eq!(host_records[0].content, "node1.example.net");
    }

    #[test]
    fn render_records_srv_rejects_out_of_range_port() {
        let templates = [RecordTemplate::Srv {
            service: "_minecraft".to_string(),
            protocol: "_tcp".to_string(),
            priority: 0,
            weight: 5,
            ttl: 0,
        }];
        let target = Target::Ipv4("203.0.113.10".parse().unwrap());
        for bad_port in [0, -1, 65536, 100_000] {
            let mut v = vars();
            v.port = bad_port;
            assert!(
                render_records(&templates, &v, &target).is_err(),
                "port {bad_port} should be rejected"
            );
        }
    }

    #[test]
    fn render_records_rejects_fqdn_exceeding_253_bytes() {
        let templates = [RecordTemplate::Address {
            name: "{name}".to_string(),
            proxied: false,
            ttl: 0,
        }];
        let target = Target::Ipv4("203.0.113.10".parse().unwrap());

        // Exactly 253 bytes: 63 + 1 + 63 + 1 + 63 + 1 + 57 + 1 + 3 = 253 -> OK
        let mut ok_vars = vars();
        ok_vars.name = "a".repeat(63);
        ok_vars.domain = format!("{}.{}.{}.com", "b".repeat(63), "c".repeat(63), "d".repeat(57));
        assert_eq!(ok_vars.fqdn().len(), 253);
        assert!(render_records(&templates, &ok_vars, &target).is_ok());

        // 254 bytes -> Err
        let mut bad_vars = vars();
        bad_vars.name = "a".repeat(63);
        bad_vars.domain = format!("{}.{}.{}.com", "b".repeat(63), "c".repeat(63), "d".repeat(58));
        assert_eq!(bad_vars.fqdn().len(), 254);
        let err = render_records(&templates, &bad_vars, &target).unwrap_err();
        assert!(err.to_string().contains("253"));
    }

    #[test]
    fn render_records_custom_renders_and_qualifies() {
        let templates = [RecordTemplate::Custom {
            record_type: DnsRecordType::TXT,
            name: "_verify.{name}".to_string(),
            content: "server={server}".to_string(),
            ttl: 60,
        }];
        let records = render_records(
            &templates,
            &vars(),
            &Target::Ipv4("203.0.113.10".parse().unwrap()),
        )
        .unwrap();
        assert_eq!(records[0].name, "_verify.mc.example.com");
        assert_eq!(records[0].content, format!("server={}", uuid::Uuid::nil()));
        assert_eq!(records[0].ttl, 60);
    }

    #[test]
    fn render_records_custom_srv_rejected() {
        let templates = [RecordTemplate::Custom {
            record_type: DnsRecordType::SRV,
            name: "x".to_string(),
            content: "y".to_string(),
            ttl: 0,
        }];
        assert!(
            render_records(
                &templates,
                &vars(),
                &Target::Ipv4("203.0.113.10".parse().unwrap())
            )
            .is_err()
        );
    }

    #[test]
    fn fqdn_name_apex_and_already_qualified_case_insensitive() {
        assert_eq!(fqdn_name("@", "example.com"), "example.com");
        assert_eq!(fqdn_name("example.com.", "example.com"), "example.com");
        assert_eq!(fqdn_name("EXAMPLE.COM", "example.com"), "EXAMPLE.COM");
        assert_eq!(fqdn_name("a.example.com", "example.com"), "a.example.com");
        assert_eq!(fqdn_name("a.EXAMPLE.COM", "example.com"), "a.EXAMPLE.COM");
        assert_eq!(fqdn_name("a", "example.com"), "a.example.com");
        assert_eq!(
            fqdn_name("notexample.com", "example.com"),
            "notexample.com.example.com"
        );
    }
}
