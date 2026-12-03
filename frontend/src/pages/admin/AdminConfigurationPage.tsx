import { faDiscord } from '@fortawesome/free-brands-svg-icons';
import { FontAwesomeIcon } from '@fortawesome/react-fontawesome';
import { Button } from '@mantine/core';
import { useQuery } from '@tanstack/react-query';
import Badge from '@/elements/data-display/Badge.tsx';
import Tabs from '@/elements/layout/Tabs.tsx';
import getCleanupJobs from '../../api/admin/getCleanupJobs.ts';
import { useExtTranslations } from '../../translations.ts';
import DomainsTab from './DomainsTab.tsx';
import MaintenanceTab, { adminCleanupQueryKey } from './MaintenanceTab.tsx';
import SettingsTab from './SettingsTab.tsx';
import SubdomainsTab from './SubdomainsTab.tsx';

export default function AdminConfigurationPage() {
  const { t: tExt } = useExtTranslations();

  const { data: cleanupJobs } = useQuery({
    queryKey: adminCleanupQueryKey,
    queryFn: () => getCleanupJobs(),
  });
  const pendingCount = cleanupJobs?.length ?? 0;

  return (
    <Tabs defaultValue='domains'>
      <Tabs.List>
        <Tabs.Tab value='domains'>{tExt('pages.admin.subdomains.tabs.domains', {})}</Tabs.Tab>
        <Tabs.Tab value='settings'>{tExt('pages.admin.subdomains.tabs.settings', {})}</Tabs.Tab>
        <Tabs.Tab value='subdomains'>{tExt('pages.admin.subdomains.tabs.subdomains', {})}</Tabs.Tab>
        <Tabs.Tab
          value='maintenance'
          rightSection={
            pendingCount > 0 ? (
              <Badge size='xs' color='yellow' variant='filled' circle>
                {pendingCount}
              </Badge>
            ) : undefined
          }
        >
          {tExt('pages.admin.subdomains.tabs.maintenance', {})}
        </Tabs.Tab>
        <Button
          component='a'
          href='https://discord.gg/4qjMWU7S8x'
          target='_blank'
          rel='noopener noreferrer'
          variant='subtle'
          size='xs'
          ml='auto'
          style={{ alignSelf: 'center' }}
          leftSection={<FontAwesomeIcon icon={faDiscord} />}
        >
          {tExt('pages.admin.subdomains.support', {})}
        </Button>
      </Tabs.List>

      <Tabs.Panel value='domains' pt='md'>
        <DomainsTab />
      </Tabs.Panel>
      <Tabs.Panel value='settings' pt='md'>
        <SettingsTab />
      </Tabs.Panel>
      <Tabs.Panel value='subdomains' pt='md'>
        <SubdomainsTab />
      </Tabs.Panel>
      <Tabs.Panel value='maintenance' pt='md'>
        <MaintenanceTab />
      </Tabs.Panel>
    </Tabs>
  );
}
