import { faRotate, faTrash } from '@fortawesome/free-solid-svg-icons';
import { FontAwesomeIcon } from '@fortawesome/react-fontawesome';
import { Center } from '@mantine/core';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { useState } from 'react';
import { httpErrorToHuman } from '@/api/axios.ts';
import Button from '@/elements/buttons/Button.tsx';
import Badge from '@/elements/data-display/Badge.tsx';
import Table, { TableData, TableRow } from '@/elements/data-display/Table.tsx';
import Group from '@/elements/layout/Group.tsx';
import Stack from '@/elements/layout/Stack.tsx';
import ConfirmationModal from '@/elements/modals/ConfirmationModal.tsx';
import Tooltip from '@/elements/overlays/Tooltip.tsx';
import FormattedTimestamp from '@/elements/time/FormattedTimestamp.tsx';
import Code from '@/elements/typography/Code.tsx';
import Text from '@/elements/typography/Text.tsx';
import { useAdminCan } from '@/plugins/usePermissions.ts';
import { useToast } from '@/providers/ToastProvider.tsx';
import type { CleanupJob } from '../../lib/schemas.ts';
import deleteCleanupJob from '../../api/admin/deleteCleanupJob.ts';
import getCleanupJobs from '../../api/admin/getCleanupJobs.ts';
import retryCleanupJob from '../../api/admin/retryCleanupJob.ts';
import { useExtTranslations } from '../../translations.ts';

export const adminCleanupQueryKey = ['dev.caloptreyx.subdomains', 'admin', 'cleanup'] as const;

export default function MaintenanceTab() {
  const { t: tExt } = useExtTranslations();
  const { addToast } = useToast();
  const queryClient = useQueryClient();
  const canManage = useAdminCan('subdomains.manage');

  const [retryingId, setRetryingId] = useState<number | null>(null);
  const [dismissTarget, setDismissTarget] = useState<CleanupJob | null>(null);

  const {
    data: jobs,
    isLoading,
    isFetching,
    error,
    refetch,
  } = useQuery({
    queryKey: adminCleanupQueryKey,
    queryFn: () => getCleanupJobs(),
  });

  const refresh = () => {
    refetch();
    queryClient.invalidateQueries({ queryKey: adminCleanupQueryKey });
  };

  const doRetry = (job: CleanupJob) => {
    if (retryingId !== null) return;
    setRetryingId(job.id);
    retryCleanupJob(job.id)
      .then((result) => {
        if (result.status === 'completed') {
          addToast(tExt('pages.admin.subdomains.maintenance.toast.retriedSuccess', {}), 'success');
        } else {
          addToast(
            tExt('pages.admin.subdomains.maintenance.toast.retriedFailed', {
              remaining: result.remaining,
              error: result.error ?? 'Unknown error',
            }),
            'error',
          );
        }
        refresh();
      })
      .catch((msg) => addToast(httpErrorToHuman(msg), 'error'))
      .finally(() => setRetryingId(null));
  };

  const doDismiss = async () => {
    if (!dismissTarget) return;
    await deleteCleanupJob(dismissTarget.id);
    addToast(tExt('pages.admin.subdomains.maintenance.toast.dismissed', {}), 'success');
    setDismissTarget(null);
    refresh();
  };

  return (
    <Stack gap='md'>
      <ConfirmationModal
        opened={dismissTarget !== null}
        onClose={() => setDismissTarget(null)}
        title={tExt('pages.admin.subdomains.maintenance.dismissModal.title', {})}
        confirm={tExt('pages.admin.subdomains.maintenance.button.dismiss', {})}
        onConfirmed={doDismiss}
      >
        {dismissTarget &&
          tExt('pages.admin.subdomains.maintenance.dismissModal.content', {
            domain: dismissTarget.domain,
            count: dismissTarget.recordCount,
          }).md()}
      </ConfirmationModal>

      <Group justify='space-between' align='center' wrap='wrap'>
        <Text size='sm' c='dimmed'>
          {tExt('pages.admin.subdomains.maintenance.description', {})}
        </Text>
        <Button
          variant='default'
          size='sm'
          loading={isFetching && !isLoading}
          leftSection={<FontAwesomeIcon icon={faRotate} />}
          onClick={() => {
            void refetch();
          }}
        >
          {tExt('pages.admin.subdomains.maintenance.button.refresh', {})}
        </Button>
      </Group>

      <Table
        columns={[
          tExt('pages.admin.subdomains.maintenance.table.columns.domain', {}),
          tExt('pages.admin.subdomains.maintenance.table.columns.records', {}),
          tExt('pages.admin.subdomains.maintenance.table.columns.attempts', {}),
          tExt('pages.admin.subdomains.maintenance.table.columns.lastError', {}),
          tExt('pages.admin.subdomains.maintenance.table.columns.nextAttempt', {}),
          ...(canManage ? [''] : []),
        ]}
        loading={isLoading}
        error={error ? httpErrorToHuman(error) : null}
        pagination={{
          total: jobs?.length ?? 0,
          perPage: Math.max(jobs?.length ?? 0, 1),
          page: 1,
          data: jobs ?? [],
        }}
        empty={
          <Center py='lg'>
            <Text c='dimmed'>{tExt('pages.admin.subdomains.maintenance.empty', {})}</Text>
          </Center>
        }
      >
        {jobs?.map((job) => (
          <TableRow key={job.id}>
            <TableData>
              <Code>{job.domain}</Code>
            </TableData>

            <TableData>
              <Tooltip
                label={
                  <Stack gap={2}>
                    {job.records.map((record, index) => (
                      <Code key={index}>
                        {record.recordType} {record.name} -&gt; {record.content}
                      </Code>
                    ))}
                    {job.records.length === 0 && <Code>-</Code>}
                  </Stack>
                }
              >
                <Badge color='gray'>{job.recordCount}</Badge>
              </Tooltip>
            </TableData>

            <TableData>
              <Badge color={job.attempts > 0 ? 'yellow' : 'gray'}>{job.attempts}</Badge>
            </TableData>

            <TableData style={{ maxWidth: 320 }}>
              {job.lastError ? (
                <Tooltip label={job.lastError} multiline maw={420}>
                  <Text size='xs' c='red' truncate='end'>
                    {job.lastError}
                  </Text>
                </Tooltip>
              ) : (
                <Text size='xs' c='dimmed'>
                  -
                </Text>
              )}
            </TableData>

            <TableData>
              <FormattedTimestamp timestamp={job.nextAttempt} />
            </TableData>

            {canManage && (
              <TableData>
                <Group gap='xs' justify='flex-end' wrap='nowrap'>
                  <Button
                    variant='default'
                    size='xs'
                    loading={retryingId === job.id}
                    disabled={retryingId !== null && retryingId !== job.id}
                    leftSection={<FontAwesomeIcon icon={faRotate} />}
                    onClick={() => doRetry(job)}
                  >
                    {tExt('pages.admin.subdomains.maintenance.button.retry', {})}
                  </Button>
                  <Button
                    color='red'
                    variant='light'
                    size='xs'
                    disabled={retryingId === job.id}
                    leftSection={<FontAwesomeIcon icon={faTrash} />}
                    onClick={() => setDismissTarget(job)}
                  >
                    {tExt('pages.admin.subdomains.maintenance.button.dismiss', {})}
                  </Button>
                </Group>
              </TableData>
            )}
          </TableRow>
        ))}
      </Table>
    </Stack>
  );
}
