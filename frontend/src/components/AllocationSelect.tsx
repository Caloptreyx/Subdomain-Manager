import { SelectProps } from '@mantine/core';
import { z } from 'zod';
import getServerAllocations from '@/api/admin/servers/allocations/getServerAllocations.ts';
import getAllocations from '@/api/server/allocations/getAllocations.ts';
import Select from '@/elements/input/Select.tsx';
import { serverAllocationSchema } from '@/lib/schemas/server/allocations.ts';
import { useSearchableResource } from '@/plugins/resource/useSearchableResource.ts';
import { formatAllocationAddress } from '../lib/schemas.ts';
import { useExtTranslations } from '../translations.ts';

type Allocation = z.infer<typeof serverAllocationSchema>;

export interface AllocationOptionSeed {
  uuid: string;
  ip: string;
  ipAlias: string | null;
  port: number;
  isPrimary?: boolean;
}

type Props = Omit<SelectProps, 'data' | 'value' | 'onChange'> & {
  serverUuid: string;
  /** Load allocations through the admin API (for the admin pages). */
  admin?: boolean;
  /** Ensures a pre-selected allocation (e.g. from page 2+) is always present in the dropdown. */
  selectedAllocation?: AllocationOptionSeed | null;
  /** Allocation UUIDs to render as disabled options. */
  disabledValues?: string[];
  value: string | null;
  onChange: (uuid: string | null, allocation: Allocation | null) => void;
};

export default function AllocationSelect({
  serverUuid,
  admin = false,
  selectedAllocation = null,
  disabledValues,
  value,
  onChange,
  ...rest
}: Props) {
  const { t: tExt } = useExtTranslations();

  const allocations = useSearchableResource<Allocation>({
    queryKey: ['dev.caloptreyx.subdomains', admin ? 'admin' : 'server', serverUuid, 'allocations'],
    fetcher: (search) =>
      admin ? getServerAllocations(serverUuid, 1, search, 100) : getAllocations(serverUuid, 1, search, 100),
  });

  const known = new Map<string, Allocation>();
  for (const allocation of allocations.items) {
    known.set(allocation.uuid, allocation);
  }

  const options = new Map<string, AllocationOptionSeed>();
  for (const allocation of allocations.items) {
    options.set(allocation.uuid, allocation);
  }
  if (selectedAllocation && !options.has(selectedAllocation.uuid)) {
    options.set(selectedAllocation.uuid, selectedAllocation);
  }

  const disabledSet = disabledValues ? new Set(disabledValues) : null;

  const data = [...options.values()].map((allocation) => ({
    label: `${formatAllocationAddress(allocation.ip, allocation.ipAlias, allocation.port)}${
      allocation.isPrimary ? ` (${tExt('pages.server.subdomains.badge.primary', {})})` : ''
    }`,
    value: allocation.uuid,
    disabled: disabledSet?.has(allocation.uuid) ?? false,
  }));

  return (
    <Select
      data={data}
      value={value}
      onChange={(uuid) => onChange(uuid, uuid ? (known.get(uuid) ?? null) : null)}
      searchable
      searchValue={allocations.search}
      onSearchChange={allocations.setSearch}
      loading={allocations.loading}
      {...rest}
    />
  );
}
