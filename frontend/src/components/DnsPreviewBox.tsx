import { faCheckCircle, faChevronDown, faChevronRight, faTimesCircle } from '@fortawesome/free-solid-svg-icons';
import { FontAwesomeIcon } from '@fortawesome/react-fontawesome';
import { Table as MantineTable, UnstyledButton } from '@mantine/core';
import { isCancel } from 'axios';
import { useEffect, useState } from 'react';
import { httpErrorToHuman } from '@/api/axios.ts';
import Badge from '@/elements/data-display/Badge.tsx';
import Spinner from '@/elements/feedback/Spinner.tsx';
import Collapse from '@/elements/layout/Collapse.tsx';
import Group from '@/elements/layout/Group.tsx';
import Paper from '@/elements/layout/Paper.tsx';
import Stack from '@/elements/layout/Stack.tsx';
import Code from '@/elements/typography/Code.tsx';
import Text from '@/elements/typography/Text.tsx';
import checkSubdomain from '../api/server/checkSubdomain.ts';
import { type CheckSubdomainResult, type PreviewRecord, SUBDOMAIN_NAME_REGEX } from '../lib/schemas.ts';
import { useExtTranslations } from '../translations.ts';

export interface SubdomainCheckState {
  checking: boolean;
  result: CheckSubdomainResult | null;
  error: string | null;
}

export function useSubdomainCheck({
  enabled,
  serverUuid,
  domainUuid,
  name,
  allocationUuid,
  excludeSubdomainUuid,
}: {
  enabled: boolean;
  serverUuid: string;
  domainUuid: string | null;
  name: string;
  allocationUuid?: string | null;
  excludeSubdomainUuid?: string | null;
}): SubdomainCheckState {
  const [state, setState] = useState<SubdomainCheckState>({
    checking: false,
    result: null,
    error: null,
  });

  const normalizedName = name.trim().toLowerCase();
  const syntaxValid = SUBDOMAIN_NAME_REGEX.test(normalizedName);

  useEffect(() => {
    if (!enabled || !domainUuid || !normalizedName || !syntaxValid) {
      setState({ checking: false, result: null, error: null });
      return;
    }

    const controller = new AbortController();
    setState((prev) => ({ ...prev, checking: true, error: null }));

    const timer = window.setTimeout(() => {
      checkSubdomain(
        serverUuid,
        {
          domainUuid,
          name: normalizedName,
          allocationUuid: allocationUuid ?? undefined,
          excludeSubdomainUuid: excludeSubdomainUuid ?? undefined,
        },
        controller.signal,
      )
        .then((result) => {
          setState({ checking: false, result, error: null });
        })
        .catch((err) => {
          if (isCancel(err)) return;
          setState({ checking: false, result: null, error: httpErrorToHuman(err) });
        });
    }, 350);

    return () => {
      window.clearTimeout(timer);
      controller.abort();
    };
  }, [enabled, serverUuid, domainUuid, normalizedName, syntaxValid, allocationUuid, excludeSubdomainUuid]);

  return state;
}

export function AvailabilityIndicator({ state }: { state: SubdomainCheckState }) {
  const { t: tExt } = useExtTranslations();

  if (state.checking) {
    return (
      <Group gap='xs'>
        <Spinner size={14} />
        <Text size='xs' c='dimmed'>
          {tExt('pages.server.subdomains.check.checking', {})}
        </Text>
      </Group>
    );
  }

  if (state.error) {
    return (
      <Group gap='xs'>
        <FontAwesomeIcon icon={faTimesCircle} style={{ color: 'var(--mantine-color-red-6)' }} />
        <Text size='xs' c='red'>
          {state.error}
        </Text>
      </Group>
    );
  }

  if (!state.result) {
    return null;
  }

  if (state.result.available) {
    return (
      <Group gap='xs'>
        <FontAwesomeIcon icon={faCheckCircle} style={{ color: 'var(--mantine-color-green-6)' }} />
        <Text size='xs' c='green' fw={500}>
          {tExt('pages.server.subdomains.check.available', {})}
        </Text>
      </Group>
    );
  }

  return (
    <Group gap='xs'>
      <FontAwesomeIcon icon={faTimesCircle} style={{ color: 'var(--mantine-color-red-6)' }} />
      <Text size='xs' c='red'>
        {state.result.reason}
      </Text>
    </Group>
  );
}

export default function DnsPreviewBox({
  records,
  defaultOpened = true,
}: {
  records: PreviewRecord[];
  defaultOpened?: boolean;
}) {
  const { t: tExt } = useExtTranslations();
  const [opened, setOpened] = useState(defaultOpened);

  if (records.length === 0) {
    return null;
  }

  return (
    <Paper withBorder p='xs' radius='sm'>
      <Stack gap='xs'>
        <UnstyledButton onClick={() => setOpened((prev) => !prev)}>
          <Group gap='xs'>
            <FontAwesomeIcon icon={opened ? faChevronDown : faChevronRight} size='xs' />
            <Text size='xs' fw={600} c='dimmed'>
              {tExt('pages.server.subdomains.check.previewTitle', { count: records.length })}
            </Text>
          </Group>
        </UnstyledButton>

        <Collapse expanded={opened}>
          <MantineTable fz='xs' verticalSpacing={4} horizontalSpacing='xs'>
            <MantineTable.Thead>
              <MantineTable.Tr>
                <MantineTable.Th>{tExt('pages.server.subdomains.check.type', {})}</MantineTable.Th>
                <MantineTable.Th>{tExt('pages.server.subdomains.check.name', {})}</MantineTable.Th>
                <MantineTable.Th>{tExt('pages.server.subdomains.check.target', {})}</MantineTable.Th>
              </MantineTable.Tr>
            </MantineTable.Thead>
            <MantineTable.Tbody>
              {records.map((record, index) => (
                <MantineTable.Tr key={`${record.recordType}-${record.name}-${index}`}>
                  <MantineTable.Td>
                    <Badge size='xs' variant='light' color={record.recordType === 'SRV' ? 'teal' : 'blue'}>
                      {record.recordType}
                    </Badge>
                  </MantineTable.Td>
                  <MantineTable.Td style={{ wordBreak: 'break-all' }}>
                    <Code fz='xs'>{record.name}</Code>
                  </MantineTable.Td>
                  <MantineTable.Td style={{ wordBreak: 'break-all' }}>
                    <Code fz='xs'>{record.content}</Code>
                  </MantineTable.Td>
                </MantineTable.Tr>
              ))}
            </MantineTable.Tbody>
          </MantineTable>
        </Collapse>
      </Stack>
    </Paper>
  );
}
