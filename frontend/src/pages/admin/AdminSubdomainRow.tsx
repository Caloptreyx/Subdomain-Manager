import { faPencil, faRotate, faTrash } from '@fortawesome/free-solid-svg-icons';
import { useQueryClient } from '@tanstack/react-query';
import { useState } from 'react';
import { httpErrorToHuman } from '@/api/axios.ts';
import CopyOnClick from '@/elements/CopyOnClick.tsx';
import Badge from '@/elements/data-display/Badge.tsx';
import { TableData, TableRow, TableSelectionCell } from '@/elements/data-display/Table.tsx';
import TableLink from '@/elements/data-display/TableLink.tsx';
import Group from '@/elements/layout/Group.tsx';
import Stack from '@/elements/layout/Stack.tsx';
import ContextMenu, { ContextMenuToggle } from '@/elements/overlays/ContextMenu.tsx';
import Tooltip from '@/elements/overlays/Tooltip.tsx';
import FormattedTimestamp from '@/elements/time/FormattedTimestamp.tsx';
import Code from '@/elements/typography/Code.tsx';
import { useAdminCan } from '@/plugins/usePermissions.ts';
import { useToast } from '@/providers/ToastProvider.tsx';
import deleteSubdomain from '../../api/admin/deleteSubdomain.ts';
import syncSubdomain from '../../api/admin/syncSubdomain.ts';
import updateSubdomain from '../../api/admin/updateSubdomain.ts';
import { type AdminSubdomain, formatAllocationAddress, getSubdomainConnectAddress } from '../../lib/schemas.ts';
import { useExtTranslations } from '../../translations.ts';
import SubdomainDeleteModal from '../server/modals/SubdomainDeleteModal.tsx';
import SubdomainEditModal from '../server/modals/SubdomainEditModal.tsx';
import { adminDomainsQueryKey } from './DomainsTab.tsx';

export default function AdminSubdomainRow({
  subdomain,
  selectable = false,
  selected = false,
  onSelectChange,
  onChanged,
}: {
  subdomain: AdminSubdomain;
  selectable?: boolean;
  selected?: boolean;
  onSelectChange?: (checked: boolean) => void;
  onChanged: () => void;
}) {
  const { t: tExt } = useExtTranslations();
  const { addToast } = useToast();
  const queryClient = useQueryClient();
  const canManage = useAdminCan('subdomains.manage');

  const [openModal, setOpenModal] = useState<'edit' | 'delete' | null>(null);
  const [syncing, setSyncing] = useState(false);

  const { address: connectAddress, hasSrv, needsPort } = getSubdomainConnectAddress(subdomain);

  const doSync = () => {
    if (syncing) return;
    setSyncing(true);
    syncSubdomain(subdomain.uuid)
      .then((result) => {
        if (result.status === 'in_sync') {
          addToast(tExt('pages.server.subdomains.toast.inSync', {}), 'success');
        } else {
          addToast(
            tExt('pages.server.subdomains.toast.repaired', { count: result.created + result.deleted }),
            'success',
          );
        }
        onChanged();
      })
      .catch((msg) => addToast(httpErrorToHuman(msg), 'error'))
      .finally(() => setSyncing(false));
  };

  const doDelete = async (force: boolean): Promise<void> => {
    await deleteSubdomain(subdomain.uuid, force);
    addToast(tExt('pages.server.subdomains.toast.deleted', {}), 'success');
    setOpenModal(null);
    onChanged();
    queryClient.invalidateQueries({ queryKey: adminDomainsQueryKey });
  };

  return (
    <>
      <SubdomainEditModal
        opened={openModal === 'edit'}
        onClose={() => setOpenModal(null)}
        serverUuid={subdomain.server.uuid}
        subdomain={subdomain}
        admin
        update={(payload) => updateSubdomain(subdomain.uuid, payload)}
        onChanged={() => {
          onChanged();
          queryClient.invalidateQueries({ queryKey: adminDomainsQueryKey });
        }}
      />
      <SubdomainDeleteModal
        opened={openModal === 'delete'}
        onClose={() => setOpenModal(null)}
        subdomain={subdomain}
        allowForce
        onDelete={doDelete}
      />

      <ContextMenu
        items={[
          {
            type: 'action',
            icon: faPencil,
            label: tExt('pages.server.subdomains.button.edit', {}),
            onClick: () => setOpenModal('edit'),
            color: 'gray',
            canAccess: canManage,
          },
          {
            type: 'action',
            icon: faRotate,
            label: tExt('pages.server.subdomains.button.sync', {}),
            onClick: doSync,
            disabled: syncing || !subdomain.allocation,
            color: 'gray',
            canAccess: canManage,
          },
          {
            type: 'action',
            icon: faTrash,
            label: tExt('pages.server.subdomains.button.delete', {}),
            onClick: () => setOpenModal('delete'),
            color: 'red',
            canAccess: canManage,
          },
        ]}
      >
        {({ items, openMenu }) => (
          <TableRow
            onContextMenu={(e) => {
              e.preventDefault();
              openMenu(e.clientX, e.clientY);
            }}
          >
            {selectable && (
              <TableSelectionCell
                id={`subdomain-select-${subdomain.uuid}`}
                checked={selected}
                onChange={(checked) => onSelectChange?.(checked)}
              />
            )}

            <TableData>
              <Group gap='xs' wrap='nowrap'>
                <CopyOnClick content={connectAddress}>
                  <Code>{connectAddress}</Code>
                </CopyOnClick>
                {hasSrv && (
                  <Tooltip label={tExt('pages.server.subdomains.tooltip.srvConnect', { fqdn: subdomain.fqdn })}>
                    <Badge color='teal' variant='light' size='xs'>
                      {tExt('pages.server.subdomains.badge.srv', {})}
                    </Badge>
                  </Tooltip>
                )}
                {needsPort && (
                  <Tooltip label={tExt('pages.server.subdomains.tooltip.portConnect', { address: connectAddress })}>
                    <Badge color='gray' variant='light' size='xs'>
                      {tExt('pages.server.subdomains.badge.portRequired', {})}
                    </Badge>
                  </Tooltip>
                )}
              </Group>
            </TableData>

            <TableData>
              <TableLink to={`/admin/servers/${subdomain.server.uuid}`}>{subdomain.server.name}</TableLink>
            </TableData>

            <TableData>
              {subdomain.allocation ? (
                <Code>
                  {formatAllocationAddress(
                    subdomain.allocation.ip,
                    subdomain.allocation.ipAlias,
                    subdomain.allocation.port,
                  )}
                </Code>
              ) : (
                <Tooltip label={tExt('pages.server.subdomains.tooltip.unknownAllocation', {})}>
                  <Badge color='yellow'>{tExt('pages.server.subdomains.badge.unknown', {})}</Badge>
                </Tooltip>
              )}
            </TableData>

            <TableData>
              <Tooltip
                label={
                  <Stack gap={2}>
                    {subdomain.records.map((record, index) => (
                      <Code key={index}>
                        {record.recordType} {record.name} -&gt; {record.content}
                      </Code>
                    ))}
                    {subdomain.records.length === 0 && <Code>-</Code>}
                  </Stack>
                }
              >
                <Badge color='gray'>{subdomain.records.length}</Badge>
              </Tooltip>
            </TableData>

            <TableData>
              <FormattedTimestamp timestamp={subdomain.created} />
            </TableData>

            <ContextMenuToggle items={items} openMenu={openMenu} />
          </TableRow>
        )}
      </ContextMenu>
    </>
  );
}
