import { axiosInstance } from '@/api/axios.ts';
import { parseFromApi } from '@/lib/serialization/api-transform.ts';
import { SUBDOMAIN_ADMIN_BASE, type SyncResult, syncResultSchema } from '../../lib/schemas.ts';

export default async (subdomainUuid: string): Promise<SyncResult> => {
  const { data } = await axiosInstance.post(`${SUBDOMAIN_ADMIN_BASE}/subdomains/${subdomainUuid}/sync`);
  return parseFromApi(syncResultSchema, data);
};
