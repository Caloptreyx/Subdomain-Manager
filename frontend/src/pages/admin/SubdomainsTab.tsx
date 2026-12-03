import { faPlus, faRotate, faSearch, faTrash } from '@fortawesome/free-solid-svg-icons';
import { FontAwesomeIcon } from '@fortawesome/react-fontawesome';
import { Center } from '@mantine/core';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { useEffect, useState } from 'react';
import Button from '@/elements/buttons/Button.tsx';
import { AdminCan } from '@/elements/Can.tsx';
import Table, { tableSelectionHeader } from '@/elements/data-display/Table.tsx';
import Select from '@/elements/input/Select.tsx';
import TextInput from '@/elements/input/TextInput.tsx';
import Group from '@/elements/layout/Group.tsx';
import ConfirmationModal from '@/elements/modals/ConfirmationModal.tsx';
import Text from '@/elements/typography/Text.tsx';
import { useSearchablePaginatedTable } from '@/plugins/resource/useSearchablePaginatedTable.ts';
import { useAdminCan } from '@/plugins/usePermissions.ts';
import { useToast } from '@/providers/ToastProvider.tsx';
import deleteSubdomain from '../../api/admin/deleteSubdomain.ts';
import getDomains from '../../api/admin/getDomains.ts';
import getSubdomains from '../../api/admin/getSubdomains.ts';
import syncSubdomain from '../../api/admin/syncSubdomain.ts';
import { useExtTranslations } from '../../translations.ts';
import AdminSubdomainRow from './AdminSubdomainRow.tsx';
import { adminDomainsQueryKey } from './DomainsTab.tsx';
import AdminSubdomainCreateModal from './modals/AdminSubdomainCreateModal.tsx';

export const adminSubdomainsQueryKey = ['dev.caloptreyx.subdomains', 'admin', 'subdomains'] as const;

export default function SubdomainsTab() {
  const { t: tExt } = useExtTranslations();
  const { addToast } = useToast();
  const queryClient = useQueryClient();
  const canManage = useAdminCan('subdomains.manage');

  const [createOpen, setCreateOpen] = useState(false);
  const [domainFilter, setDomainFilter] = useState<string | null>(null);
  const [selectedUuids, setSelectedUuids] = useState<Set<string>>(() => new Set());
  const [bulkDeleteOpen, setBulkDeleteOpen] = useState(false);
  const [bulkSyncing, setBulkSyncing] = useState(false);

  const { data: domains } = useQuery({
    queryKey: adminDomainsQueryKey,
    queryFn: () => getDomains(),
  });

  const {
    data: subdomains,
    loading,
    error,
    search,
    setSearch,
    setPage,
    setPerPage,
    refetch,
  } = useSearchablePaginatedTable({
    queryKey: adminSubdomainsQueryKey,
    deps: [domainFilter],
    fetcher: (page, search, perPage) => getSubdomains(page, search, perPage, domainFilter),
  });

  const visibleItems = subdomains?.data ?? [];

  useEffect(() => {
    const visibleSet = new Set(visibleItems.map((s) => s.uuid));
    setSelectedUuids((prev) => {
      if (prev.size === 0) return prev;
      const next = new Set([...prev].filter((uuid) => visibleSet.has(uuid)));
      return next.size === prev.size ? prev : next;
    });
  }, [visibleItems]);

  const allSelected = visibleItems.length > 0 && visibleItems.every((s) => selectedUuids.has(s.uuid));
  const someSelected = !allSelected && visibleItems.some((s) => selectedUuids.has(s.uuid));

  const toggleAll = (checked: boolean) => {
    if (checked) {
      setSelectedUuids(new Set(visibleItems.map((s) => s.uuid)));
    } else {
      setSelectedUuids(new Set());
    }
  };

  const toggleOne = (uuid: string, checked: boolean) => {
    setSelectedUuids((prev) => {
      const next = new Set(prev);
      if (checked) {
        next.add(uuid);
      } else {
        next.delete(uuid);
      }
      return next;
    });
  };

  const handleCreated = () => {
    refetch();
    queryClient.invalidateQueries({ queryKey: adminDomainsQueryKey });
  };

  const doBulkDelete = async () => {
    const targets = [...selectedUuids];
    let deleted = 0;
    let failed = 0;

    for (const uuid of targets) {
      try {
        await deleteSubdomain(uuid, false);
        deleted++;
      } catch {
        failed++;
      }
    }

    setBulkDeleteOpen(false);
    setSelectedUuids(new Set());
    refetch();
    queryClient.invalidateQueries({ queryKey: adminDomainsQueryKey });

    if (failed === 0) {
      addToast(tExt('pages.admin.subdomains.subdomains.bulk.deletedToast', { count: deleted }), 'success');
    } else {
      addToast(
        tExt('pages.admin.subdomains.subdomains.bulk.deletedPartialToast', { deleted, failed }),
        deleted > 0 ? 'warning' : 'error',
      );
    }
  };

  const doBulkSync = async () => {
    if (bulkSyncing || selectedUuids.size === 0) return;
    setBulkSyncing(true);

    const targets = [...selectedUuids];
    let repaired = 0;
    let inSync = 0;
    let failed = 0;

    for (const uuid of targets) {
      try {
        const result = await syncSubdomain(uuid);
        if (result.status === 'repaired') {
          repaired++;
        } else {
          inSync++;
        }
      } catch {
        failed++;
      }
    }

    setBulkSyncing(false);
    setSelectedUuids(new Set());
    refetch();

    if (failed === 0) {
      addToast(
        tExt('pages.admin.subdomains.subdomains.bulk.syncedToast', {
          total: targets.length,
          repaired,
          inSync,
        }),
        'success',
      );
    } else {
      addToast(
        tExt('pages.admin.subdomains.subdomains.bulk.syncedPartialToast', {
          total: targets.length,
          repaired,
          inSync,
          failed,
        }),
        repaired + inSync > 0 ? 'warning' : 'error',
      );
    }
  };

  return (
    <>
      <AdminSubdomainCreateModal opened={createOpen} onClose={() => setCreateOpen(false)} onCreated={handleCreated} />

      <ConfirmationModal
        opened={bulkDeleteOpen}
        onClose={() => setBulkDeleteOpen(false)}
        title={tExt('pages.admin.subdomains.subdomains.bulk.deleteTitle', {})}
        confirm={tExt('pages.admin.subdomains.subdomains.bulk.deleteSelected', {})}
        onConfirmed={doBulkDelete}
      >
        {tExt('pages.admin.subdomains.subdomains.bulk.deleteContent', { count: selectedUuids.size }).md()}
      </ConfirmationModal>

      <Group justify='space-between' mb='md' wrap='wrap'>
        <Group gap='sm'>
          {canManage && selectedUuids.size > 0 && (
            <>
              <Text size='sm' c='dimmed'>
                {tExt('pages.admin.subdomains.subdomains.bulk.selected', { count: selectedUuids.size })}
              </Text>
              <Button
                variant='default'
                size='sm'
                loading={bulkSyncing}
                leftSection={<FontAwesomeIcon icon={faRotate} />}
                onClick={doBulkSync}
              >
                {tExt('pages.admin.subdomains.subdomains.bulk.syncSelected', {})}
              </Button>
              <Button
                color='red'
                size='sm'
                leftSection={<FontAwesomeIcon icon={faTrash} />}
                onClick={() => setBulkDeleteOpen(true)}
              >
                {tExt('pages.admin.subdomains.subdomains.bulk.deleteSelected', {})}
              </Button>
            </>
          )}
        </Group>

        <Group gap='sm'>
          <Select
            placeholder={tExt('pages.admin.subdomains.subdomains.filterDomain', {})}
            data={(domains ?? []).map((domain) => ({ value: domain.uuid, label: domain.domain }))}
            value={domainFilter}
            onChange={setDomainFilter}
            clearable
            searchable
            w={220}
          />
          <TextInput
            placeholder={tExt('pages.admin.subdomains.subdomains.search', {})}
            value={search}
            onChange={(e) => setSearch(e.target.value)}
            leftSection={<FontAwesomeIcon icon={faSearch} />}
            w={260}
          />
          <AdminCan action='subdomains.manage'>
            <Button onClick={() => setCreateOpen(true)} color='blue' leftSection={<FontAwesomeIcon icon={faPlus} />}>
              {tExt('pages.server.subdomains.button.create', {})}
            </Button>
          </AdminCan>
        </Group>
      </Group>

      <Table
        columns={[
          ...(canManage
            ? [
                tableSelectionHeader({
                  checked: allSelected,
                  indeterminate: someSelected,
                  onChange: toggleAll,
                }),
              ]
            : []),
          tExt('pages.admin.subdomains.subdomains.table.columns.subdomain', {}),
          tExt('pages.admin.subdomains.subdomains.table.columns.server', {}),
          tExt('pages.admin.subdomains.subdomains.table.columns.allocation', {}),
          tExt('pages.admin.subdomains.subdomains.table.columns.records', {}),
          tExt('pages.admin.subdomains.subdomains.table.columns.created', {}),
          '',
        ]}
        loading={loading}
        error={error}
        pagination={subdomains}
        onPageSelect={setPage}
        onPerPageSelect={setPerPage}
        empty={
          <Center py='lg'>
            <Text c='dimmed'>{tExt('pages.admin.subdomains.subdomains.empty', {})}</Text>
          </Center>
        }
      >
        {visibleItems.map((subdomain) => (
          <AdminSubdomainRow
            key={subdomain.uuid}
            subdomain={subdomain}
            selectable={canManage}
            selected={selectedUuids.has(subdomain.uuid)}
            onSelectChange={(checked) => toggleOne(subdomain.uuid, checked)}
            onChanged={refetch}
          />
        ))}
      </Table>
    </>
  );
}
