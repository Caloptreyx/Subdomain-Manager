import { defineEnglishItem, defineTranslations } from 'shared';

const translations = defineTranslations({
  items: {
    subdomain: defineEnglishItem('Subdomain', 'Subdomains'),
    record: defineEnglishItem('Record', 'Records'),
  },
  translations: {
    serverForm: {
      subdomainsLimit: 'Subdomains',
      subdomainsLimitDescription: 'Maximum number of subdomains this server may create.',
      subdomainsLimitDefaultDescription:
        'Maximum number of subdomains this server may create. Leave empty to use the extension default.',
      subdomainsLimitDefaultPlaceholder: 'Default',
    },
    pages: {
      server: {
        subdomains: {
          title: 'Subdomains',
          subtitle: '{count} of {limit} subdomains used',
          empty: 'No subdomains have been created yet.',
          button: {
            create: 'Create Subdomain',
            edit: 'Edit',
            save: 'Save changes',
            sync: 'Sync DNS',
            delete: 'Delete',
          },
          badge: {
            unknown: 'Unknown',
            primary: 'Primary',
            srv: 'SRV',
            portRequired: 'Port required',
          },
          tooltip: {
            limitReached: 'This server has reached its limit of {limit} subdomains.',
            noDomains: 'No domains are configured. Ask an administrator to add one.',
            unknownAllocation: 'Allocation was removed or the server was transferred — assign a new one.',
            srvConnect: 'Includes an SRV record — players can connect directly with {fqdn} (no port needed).',
            portConnect: 'No SRV record — players must include the port ({address}) when connecting.',
          },
          table: {
            columns: {
              subdomain: 'Subdomain',
              allocation: 'Allocation',
              records: 'Records',
              created: 'Created',
            },
          },
          check: {
            checking: 'Checking availability…',
            available: 'Available',
            previewTitle: 'DNS records preview ({count})',
            type: 'Type',
            name: 'Name',
            target: 'Target',
          },
          modal: {
            create: {
              title: 'Create Subdomain',
              domain: 'Domain',
              name: 'Name',
              nameDescription: 'Lowercase letters, numbers and dashes only.',
              allocation: 'Allocation',
              preview: 'This subdomain will be reachable at {fqdn}',
            },
            edit: {
              title: 'Edit Subdomain',
              content: 'Update the domain, name or allocation for {fqdn}. Its DNS records will be updated.',
            },
            delete: {
              title: 'Delete Subdomain',
              content: 'Are you sure you want to delete **{fqdn}**? Its DNS records will be removed.',
              dnsFailed:
                'The DNS records could not be deleted: {error}\nYou can delete the subdomain anyway and leave the DNS records in place.',
              forceConfirm: 'Delete anyway (leave DNS records)',
            },
          },
          toast: {
            created: 'Subdomain created.',
            updated: 'Subdomain updated.',
            deleted: 'Subdomain deleted.',
            inSync: 'DNS records are in sync.',
            repaired: 'Repaired {count} missing or drifted DNS record(s).',
          },
        },
      },
      admin: {
        subdomains: {
          support: 'Support & feature requests',
          tabs: {
            domains: 'Domains',
            settings: 'Settings',
            subdomains: 'Subdomains',
            maintenance: 'Maintenance',
          },
          domains: {
            empty: 'No domains are configured yet.',
            button: {
              add: 'Add Domain',
              verify: 'Verify',
              edit: 'Edit',
              delete: 'Delete',
            },
            scope: {
              all: 'All servers',
              nestsCount: '{count} nest(s)',
              eggsCount: '{count} egg(s)',
            },
            table: {
              columns: {
                domain: 'Domain',
                provider: 'Provider',
                zoneId: 'Zone ID',
                scope: 'Scope',
                enabled: 'Enabled',
                subdomains: 'Subdomains',
                created: 'Created',
              },
            },
            provider: {
              cloudflare: 'Cloudflare',
              bunny: 'Bunny.net',
              powerdns: 'PowerDNS',
            },
            modal: {
              titleCreate: 'Add Domain',
              titleEdit: 'Edit Domain',
              form: {
                domain: 'Domain',
                provider: 'Provider',
                zoneId: 'Zone ID',
                zoneIdCloudflare: 'Zone ID from the zone overview.',
                zoneIdBunny: 'Numeric DNS zone id from the URL.',
                zoneName: 'Zone',
                zoneIdPowerdns: 'Zone name as configured in PowerDNS, e.g. example.com',
                apiUrl: 'API URL',
                apiUrlPowerdns: 'PowerDNS webserver URL reachable from the panel, e.g. http://10.0.0.2:8081',
                apiUrlKeep: 'leave empty to keep current (requires the API key when changed)',
                credential: 'API Token',
                credentialApiKey: 'API Key',
                credentialKeep: 'leave empty to keep current',
                allowedNests: 'Allowed Nests',
                allowedNestsPlaceholder: 'All nests',
                allowedEggs: 'Allowed Eggs',
                allowedEggsPlaceholder: 'All eggs',
                scopeDescription:
                  'Leave both empty to allow all servers. If either is set, servers matching any selected nest or egg may use this domain.',
                required: 'Required',
              },
            },
            deleteModal: {
              title: 'Delete Domain',
              content: 'Are you sure you want to delete **{domain}**?',
              hasSubdomains:
                'This domain still has {count} subdomain(s). Deleting it will also delete all of them and their DNS records.',
              forceConfirm: 'Delete domain and all its subdomains',
            },
            toast: {
              created: 'Domain added.',
              updated: 'Domain updated.',
              deleted: 'Domain deleted.',
              verified: 'Credentials verified, zone: {zone}',
            },
          },
          settings: {
            form: {
              blacklist: 'Name Blacklist',
              blacklistDescription: 'Regular expressions matched case-insensitively against requested subdomain names.',
              defaultLimit: 'Default Subdomain Limit',
              defaultLimitDescription: 'Subdomain limit applied to new servers unless overridden.',
              defaultRecords: 'Default Record Templates',
              nestOverrides: 'Nest Overrides',
              nestOverridesDescription:
                'Override the record templates for servers using any egg of a nest. Egg overrides take precedence.',
              addNestOverride: 'Add nest override',
              eggOverrides: 'Egg Overrides',
              eggOverridesDescription:
                'Override the record templates for servers using a specific egg. These win over nest overrides.',
              addEggOverride: 'Add egg override',
              removeOverride: 'Remove',
              egg: 'Egg',
            },
            templates: {
              kind: 'Type',
              kindAddress: 'Address (A/AAAA/CNAME)',
              kindSrv: 'SRV',
              kindCustom: 'Custom',
              name: 'Name',
              proxied: 'Proxied',
              ttl: 'TTL (0 = auto)',
              service: 'Service',
              protocol: 'Protocol',
              priority: 'Priority',
              weight: 'Weight',
              recordType: 'Record Type',
              content: 'Content',
              add: 'Add record template',
              remove: 'Remove record template',
              empty: 'No record templates. Subdomains will be created without DNS records.',
            },
            placeholders: {
              title: 'Template placeholders',
              content:
                'Record template fields support the placeholders below. A TTL of 0 means the provider default ("auto").',
            },
            toast: {
              saved: 'Settings saved.',
            },
            button: {
              save: 'Save',
            },
          },
          subdomains: {
            empty: 'No subdomains exist yet.',
            createNotice:
              'Admins can create subdomains on any server. The server limit, name blacklist and domain scoping do not apply.',
            search: 'Search subdomains…',
            filterDomain: 'All domains',
            bulk: {
              selected: '{count} selected',
              syncSelected: 'Sync selected',
              deleteSelected: 'Delete selected',
              deleteTitle: 'Delete Selected Subdomains',
              deleteContent:
                'Are you sure you want to delete **{count}** selected subdomain(s)? Their DNS records will be removed.',
              deletedToast: 'Deleted {count} subdomain(s).',
              deletedPartialToast: 'Deleted {deleted} subdomain(s); {failed} failed.',
              syncedToast: 'Synced {total} subdomain(s): {repaired} repaired, {inSync} in sync.',
              syncedPartialToast:
                'Synced {total} subdomain(s): {repaired} repaired, {inSync} in sync, {failed} failed.',
            },
            table: {
              columns: {
                subdomain: 'Subdomain',
                server: 'Server',
                allocation: 'Allocation',
                records: 'Records',
                created: 'Created',
              },
            },
          },
          maintenance: {
            title: 'DNS Cleanup Queue',
            description:
              'DNS records that failed to delete during server deletion, allocation removal, transfer, or subdomain rename are retried automatically with exponential backoff.',
            empty: 'No pending DNS cleanup jobs.',
            button: {
              refresh: 'Refresh',
              retry: 'Retry now',
              dismiss: 'Dismiss',
            },
            table: {
              columns: {
                domain: 'Domain',
                records: 'Records',
                attempts: 'Attempts',
                lastError: 'Last Error',
                nextAttempt: 'Next Attempt',
              },
            },
            dismissModal: {
              title: 'Dismiss Cleanup Job',
              content:
                'Are you sure you want to dismiss this cleanup job for **{domain}**? Any remaining remote DNS records ({count}) will be left in place.',
            },
            toast: {
              retriedSuccess: 'Cleanup job completed and remote DNS records removed.',
              retriedFailed: 'Retry failed ({remaining} record(s) remaining): {error}',
              dismissed: 'Cleanup job dismissed.',
            },
          },
        },
      },
    },
  },
});

export const useExtTranslations = translations.useTranslations.bind(translations);
export const getExtTranslations = translations.getTranslations.bind(translations);

export default translations;
