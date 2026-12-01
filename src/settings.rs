use garde::Validate;
use serde::{Deserialize, Serialize};
use shared::extensions::settings::{
    ExtensionSettings, SettingsDeserializeExt, SettingsDeserializer, SettingsSerializeExt,
    SettingsSerializer,
};
use std::sync::LazyLock;
use utoipa::ToSchema;

use crate::providers::DnsRecordType;

/// Maximum compiled regex size (1 MiB) to guard against pathological patterns.
pub const REGEX_SIZE_LIMIT: usize = 1 << 20;

static SRV_LABEL_REGEX: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new("^_[a-z0-9-]+$").expect("invalid srv label regex")
});

/// A template describing one DNS record to create when a subdomain is added.
/// Strings may contain `{name}`, `{domain}`, `{fqdn}`, `{ip}`, `{port}`,
/// `{server}` and `{server_name}` placeholders, rendered at creation time.
/// A `ttl` of `0` means the provider's "auto" value.
#[derive(ToSchema, Validate, Serialize, Deserialize, Clone)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RecordTemplate {
    /// Creates an A, AAAA or CNAME record depending on what the resolved
    /// allocation target is (IPv4, IPv6 or hostname).
    Address {
        #[garde(length(chars, min = 1, max = 255))]
        #[schema(min_length = 1, max_length = 255)]
        name: String,
        #[garde(skip)]
        proxied: bool,
        #[garde(range(max = 86_400))]
        #[schema(minimum = 0, maximum = 86_400)]
        ttl: u32,
    },
    /// Creates an SRV record named `{service}.{protocol}.{name}.{domain}`
    /// pointing at `{fqdn}` (or the hostname alias directly) on the allocation's port.
    Srv {
        #[garde(length(chars, min = 1, max = 63))]
        #[schema(min_length = 1, max_length = 63)]
        service: String,
        #[garde(length(chars, min = 1, max = 63))]
        #[schema(min_length = 1, max_length = 63)]
        protocol: String,
        #[garde(skip)]
        priority: u16,
        #[garde(skip)]
        weight: u16,
        #[garde(range(max = 86_400))]
        #[schema(minimum = 0, maximum = 86_400)]
        ttl: u32,
    },
    /// Creates a record of an explicit type with a rendered name and content.
    Custom {
        #[garde(skip)]
        record_type: DnsRecordType,
        #[garde(length(chars, min = 1, max = 255))]
        #[schema(min_length = 1, max_length = 255)]
        name: String,
        #[garde(length(chars, min = 1, max = 1024))]
        #[schema(min_length = 1, max_length = 1024)]
        content: String,
        #[garde(range(max = 86_400))]
        #[schema(minimum = 0, maximum = 86_400)]
        ttl: u32,
    },
}

/// Validates semantic rules for a list of record templates.
pub fn validate_record_templates(scope: &str, templates: &[RecordTemplate]) -> Vec<String> {
    let mut errors = Vec::new();
    for (index, template) in templates.iter().enumerate() {
        let label = format!("{scope}[{index}]");
        match template {
            RecordTemplate::Address { name, .. } => {
                if name.trim().is_empty() || name.chars().any(char::is_whitespace) {
                    errors.push(format!("{label}.name must not be empty or contain whitespace"));
                }
            }
            RecordTemplate::Srv {
                service, protocol, ..
            } => {
                if !SRV_LABEL_REGEX.is_match(service) {
                    errors.push(format!(
                        "{label}.service `{service}` must match ^_[a-z0-9-]+$"
                    ));
                }
                if !SRV_LABEL_REGEX.is_match(protocol) {
                    errors.push(format!(
                        "{label}.protocol `{protocol}` must match ^_[a-z0-9-]+$"
                    ));
                }
            }
            RecordTemplate::Custom {
                record_type,
                name,
                content,
                ..
            } => {
                if *record_type == DnsRecordType::SRV {
                    errors.push(format!(
                        "{label}.record_type cannot be SRV; use the `srv` template kind"
                    ));
                }
                if name.trim().is_empty() || name.chars().any(char::is_whitespace) {
                    errors.push(format!("{label}.name must not be empty or contain whitespace"));
                }
                if content.trim().is_empty() {
                    errors.push(format!("{label}.content must not be empty"));
                }
            }
        }
    }
    errors
}

/// Per-egg record template overrides.
#[derive(ToSchema, Validate, Serialize, Deserialize, Clone)]
pub struct EggRecords {
    #[garde(skip)]
    pub egg_uuid: uuid::Uuid,
    #[garde(length(max = 20), dive)]
    pub records: Vec<RecordTemplate>,
}

/// Per-nest record template overrides, used for servers whose egg has no
/// override of its own.
#[derive(ToSchema, Validate, Serialize, Deserialize, Clone)]
pub struct NestRecords {
    #[garde(skip)]
    pub nest_uuid: uuid::Uuid,
    #[garde(length(max = 20), dive)]
    pub records: Vec<RecordTemplate>,
}

#[derive(ToSchema, Validate, Serialize, Deserialize, Clone)]
pub struct ExtensionSettingsData {
    /// Regexes matched case-insensitively against requested subdomain names.
    #[garde(length(max = 100), inner(length(chars, min = 1, max = 255)))]
    pub blacklist: Vec<String>,
    /// Subdomain limit applied to new servers when the create payload does
    /// not carry `feature_limits.subdomains`.
    #[garde(range(min = 0))]
    #[schema(minimum = 0)]
    pub default_limit: i32,
    /// Record templates used for servers without an egg or nest override.
    #[garde(length(max = 20), dive)]
    pub default_records: Vec<RecordTemplate>,
    /// Per-nest record template overrides.
    #[garde(length(max = 100), dive)]
    #[serde(default)]
    pub nest_records: Vec<NestRecords>,
    /// Per-egg record template overrides; these win over nest overrides.
    #[garde(length(max = 200), dive)]
    pub egg_records: Vec<EggRecords>,
}

impl Default for ExtensionSettingsData {
    fn default() -> Self {
        Self {
            blacklist: vec![
                "^www$".to_string(),
                "^mail$".to_string(),
                "^admin$".to_string(),
                "^panel$".to_string(),
            ],
            default_limit: 0,
            default_records: vec![
                RecordTemplate::Address {
                    name: "{name}".to_string(),
                    proxied: false,
                    ttl: 0,
                },
                RecordTemplate::Srv {
                    service: "_minecraft".to_string(),
                    protocol: "_tcp".to_string(),
                    priority: 0,
                    weight: 5,
                    ttl: 0,
                },
            ],
            nest_records: Vec::new(),
            egg_records: Vec::new(),
        }
    }
}

impl ExtensionSettingsData {
    /// Compiles the configured blacklist patterns with a size limit. Invalid
    /// patterns are skipped here - they are rejected at write time by the
    /// settings route.
    pub fn compiled_blacklist(&self) -> Vec<regex::Regex> {
        self.blacklist
            .iter()
            .filter_map(|pattern| {
                regex::RegexBuilder::new(pattern)
                    .case_insensitive(true)
                    .size_limit(REGEX_SIZE_LIMIT)
                    .build()
                    .ok()
            })
            .collect()
    }

    /// Record templates for a server: the egg override, else the nest
    /// override, else `default_records`.
    pub fn records_for(&self, egg_uuid: uuid::Uuid, nest_uuid: uuid::Uuid) -> &[RecordTemplate] {
        if let Some(entry) = self
            .egg_records
            .iter()
            .find(|entry| entry.egg_uuid == egg_uuid)
        {
            return &entry.records;
        }
        if let Some(entry) = self
            .nest_records
            .iter()
            .find(|entry| entry.nest_uuid == nest_uuid)
        {
            return &entry.records;
        }
        &self.default_records
    }
}

#[async_trait::async_trait]
impl SettingsSerializeExt for ExtensionSettingsData {
    async fn serialize(
        &self,
        serializer: SettingsSerializer,
    ) -> Result<SettingsSerializer, anyhow::Error> {
        Ok(serializer
            .write_serde_setting("blacklist", &self.blacklist)?
            .write_serde_setting("default_limit", &self.default_limit)?
            .write_serde_setting("default_records", &self.default_records)?
            .write_serde_setting("nest_records", &self.nest_records)?
            .write_serde_setting("egg_records", &self.egg_records)?)
    }
}

pub struct ExtensionSettingsDataDeserializer;

#[async_trait::async_trait]
impl SettingsDeserializeExt for ExtensionSettingsDataDeserializer {
    async fn deserialize_boxed(
        &self,
        deserializer: SettingsDeserializer<'_>,
    ) -> Result<ExtensionSettings, anyhow::Error> {
        let defaults = ExtensionSettingsData::default();

        Ok(Box::new(ExtensionSettingsData {
            blacklist: deserializer
                .read_serde_setting("blacklist")
                .unwrap_or(defaults.blacklist),
            default_limit: deserializer
                .read_serde_setting("default_limit")
                .unwrap_or(defaults.default_limit),
            default_records: deserializer
                .read_serde_setting("default_records")
                .unwrap_or(defaults.default_records),
            nest_records: deserializer
                .read_serde_setting("nest_records")
                .unwrap_or(defaults.nest_records),
            egg_records: deserializer
                .read_serde_setting("egg_records")
                .unwrap_or(defaults.egg_records),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn address(name: &str) -> RecordTemplate {
        RecordTemplate::Address {
            name: name.to_string(),
            proxied: false,
            ttl: 0,
        }
    }

    fn record_name(records: &[RecordTemplate]) -> &str {
        match records {
            [RecordTemplate::Address { name, .. }] => name,
            _ => panic!("expected a single address template"),
        }
    }

    #[test]
    fn records_for_prefers_egg_then_nest_then_default() {
        let nest = uuid::Uuid::from_u128(1);
        let egg = uuid::Uuid::from_u128(2);
        let sibling_egg = uuid::Uuid::from_u128(3);
        let other_nest = uuid::Uuid::from_u128(4);

        let settings = ExtensionSettingsData {
            default_records: vec![address("default")],
            nest_records: vec![NestRecords {
                nest_uuid: nest,
                records: vec![address("nest")],
            }],
            egg_records: vec![EggRecords {
                egg_uuid: egg,
                records: vec![address("egg")],
            }],
            ..Default::default()
        };

        assert_eq!(record_name(settings.records_for(egg, nest)), "egg");
        assert_eq!(record_name(settings.records_for(sibling_egg, nest)), "nest");
        assert_eq!(
            record_name(settings.records_for(sibling_egg, other_nest)),
            "default"
        );
    }

    #[test]
    fn records_for_keeps_an_empty_nest_override() {
        let nest = uuid::Uuid::from_u128(1);
        let settings = ExtensionSettingsData {
            default_records: vec![address("default")],
            nest_records: vec![NestRecords {
                nest_uuid: nest,
                records: Vec::new(),
            }],
            ..Default::default()
        };

        assert!(
            settings
                .records_for(uuid::Uuid::from_u128(2), nest)
                .is_empty()
        );
    }

    #[test]
    fn validate_record_templates_enforces_semantic_rules() {
        assert!(validate_record_templates(
            "default_records",
            &ExtensionSettingsData::default().default_records
        )
        .is_empty());

        let bad = vec![
            RecordTemplate::Address {
                name: "bad name".to_string(),
                proxied: false,
                ttl: 0,
            },
            RecordTemplate::Srv {
                service: "minecraft".to_string(),
                protocol: "_TCP".to_string(),
                priority: 0,
                weight: 5,
                ttl: 0,
            },
            RecordTemplate::Custom {
                record_type: DnsRecordType::SRV,
                name: "   ".to_string(),
                content: "   ".to_string(),
                ttl: 0,
            },
        ];

        let errors = validate_record_templates("default_records", &bad);
        assert_eq!(errors.len(), 6);
    }

    #[test]
    fn garde_caps_collection_sizes() {
        let too_many_blacklist = ExtensionSettingsData {
            blacklist: vec!["^a$".to_string(); 101],
            ..Default::default()
        };
        assert!(too_many_blacklist.validate().is_err());

        let too_many_records = ExtensionSettingsData {
            default_records: vec![address("{name}"); 21],
            ..Default::default()
        };
        assert!(too_many_records.validate().is_err());
    }
}
