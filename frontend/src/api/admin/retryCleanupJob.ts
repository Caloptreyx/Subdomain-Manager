import { axiosInstance } from '@/api/axios.ts';
import { parseFromApi } from '@/lib/serialization/api-transform.ts';
import { type CleanupRetryResult, cleanupRetryResultSchema, SUBDOMAIN_ADMIN_BASE } from '../../lib/schemas.ts';

export default async (id: number): Promise<CleanupRetryResult> => {
  const { data } = await axiosInstance.post(`${SUBDOMAIN_ADMIN_BASE}/cleanup/${id}/retry`);
  return parseFromApi(cleanupRetryResultSchema, data);
};
