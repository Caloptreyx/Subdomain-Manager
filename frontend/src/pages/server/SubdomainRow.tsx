import { faPencil, faRotate, faTrash } from '@fortawesome/free-solid-svg-icons';
import { useQueryClient } from '@tanstack/react-query';
import { useState } from 'react';
import { z } from 'zod';
import { httpErrorToHuman } from '@/api/axios.ts';
import CopyOnClick from '@/elements/CopyOnClick.tsx';
import Badge from '@/elements/data-display/Badge.tsx';
import { TableData, TableRow } from '@/elements/data-display/Table.tsx';
import Group from '@/elements/layout/Group.tsx';
import Stack from '@/elements/layout/Stack.tsx';
import ContextMenu, { ContextMenuToggle } from '@/elements/overlays/ContextMenu.tsx';
import Tooltip from '@/elements/overlays/Tooltip.tsx';
import FormattedTimestamp from '@/elements/time/FormattedTimestamp.tsx';
import Code from '@/elements/typography/Code.tsx';
import { useServerCan } from '@/plugins/usePermissions.ts';
import { useToast } from '@/providers/ToastProvider.tsx';
import deleteSubdomain from '../../api/server/deleteSubdomain.ts';
import syncSubdomain from '../../api/server/syncSubdomain.ts';
import updateSubdomain from '../../api/server/updateSubdomain.ts';
import {
  domainRefSchema,
  formatAllocationAddress,
  getSubdomainConnectAddress,
  type Subdomain,
} from '../../lib/schemas.ts';
import { useExtTranslations } from '../../translations.ts';
import SubdomainDeleteModal from './modals/SubdomainDeleteModal.tsx';
import SubdomainEditModal from './modals/SubdomainEditModal.tsx';
import { serverSubdomainsQueryKey } from './ServerSubdomainsPage.tsx';

export default function SubdomainRow({
  subdomain,
  serverUuid,
  domains,
  onChanged,
}: {
  subdomain: Subdomain;
  serverUuid: string;
  domains: z.infer<typeof domainRefSchema>[];
  onChanged: () => void;
}) {
  const { t: tExt } = useExtTranslations();
  const { addToast } = useToast();
  const queryClient = useQueryClient();

  const [openModal, setOpenModal] = useState<'edit' | 'delete' | null>(null);
  const [syncing, setSyncing] = useState(false);
  const canUpdate = useServerCan('subdomains.update');
  const canDelete = useServerCan('subdomains.delete');

  const { address: connectAddress, hasSrv, needsPort } = getSubdomainConnectAddress(subdomain);

  const refresh = () => {
    onChanged();
    queryClient.invalidateQueries({ queryKey: serverSubdomainsQueryKey(serverUuid) });
  };

  const doSync = () => {
    if (syncing) return;
    setSyncing(true);
    syncSubdomain(serverUuid, subdomain.uuid)
      .then((result) => {
        if (result.status === 'in_sync') {
          addToast(tExt('pages.server.subdomains.toast.inSync', {}), 'success');
        } else {
          addToast(
            tExt('pages.server.subdomains.toast.repaired', { count: result.created + result.deleted }),
            'success',
          );
        }
        refresh();
      })
      .catch((msg) => addToast(httpErrorToHuman(msg), 'error'))
      .finally(() => setSyncing(false));
  };

  const doDelete = async (): Promise<void> => {
    await deleteSubdomain(serverUuid, subdomain.uuid);
    addToast(tExt('pages.server.subdomains.toast.deleted', {}), 'success');
    setOpenModal(null);
    refresh();
  };

  return (
    <>
      <SubdomainEditModal
        opened={openModal === 'edit'}
        onClose={() => setOpenModal(null)}
        serverUuid={serverUuid}
        subdomain={subdomain}
        domains={domains}
        update={(payload) => updateSubdomain(serverUuid, subdomain.uuid, payload)}
        onChanged={refresh}
      />
      <SubdomainDeleteModal
        opened={openModal === 'delete'}
        onClose={() => setOpenModal(null)}
        subdomain={subdomain}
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
            canAccess: canUpdate,
          },
          {
            type: 'action',
            icon: faRotate,
            label: tExt('pages.server.subdomains.button.sync', {}),
            onClick: doSync,
            disabled: syncing || !subdomain.allocation,
            color: 'gray',
            canAccess: canUpdate,
          },
          {
            type: 'action',
            icon: faTrash,
            label: tExt('pages.server.subdomains.button.delete', {}),
            onClick: () => setOpenModal('delete'),
            color: 'red',
            canAccess: canDelete,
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
