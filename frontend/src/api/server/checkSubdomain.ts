import { axiosInstance } from '@/api/axios.ts';
import { parseFromApi } from '@/lib/serialization/api-transform.ts';
import { type CheckSubdomainResult, checkSubdomainResultSchema, subdomainClientBase } from '../../lib/schemas.ts';

export interface CheckSubdomainParams {
  domainUuid: string;
  name: string;
  allocationUuid?: string | null;
  excludeSubdomainUuid?: string | null;
}

export default async (
  serverUuid: string,
  params: CheckSubdomainParams,
  signal?: AbortSignal,
): Promise<CheckSubdomainResult> => {
  const { data } = await axiosInstance.get(`${subdomainClientBase(serverUuid)}/check`, {
    params: {
      domain_uuid: params.domainUuid,
      name: params.name,
      ...(params.allocationUuid ? { allocation_uuid: params.allocationUuid } : {}),
      ...(params.excludeSubdomainUuid ? { exclude_subdomain_uuid: params.excludeSubdomainUuid } : {}),
    },
    signal,
  });
  return parseFromApi(checkSubdomainResultSchema, data);
};
