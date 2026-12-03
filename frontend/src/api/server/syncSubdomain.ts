import { axiosInstance } from '@/api/axios.ts';
import { parseFromApi } from '@/lib/serialization/api-transform.ts';
import { subdomainClientBase, type SyncResult, syncResultSchema } from '../../lib/schemas.ts';

export default async (serverUuid: string, subdomainUuid: string): Promise<SyncResult> => {
  const { data } = await axiosInstance.post(`${subdomainClientBase(serverUuid)}/${subdomainUuid}/sync`);
  return parseFromApi(syncResultSchema, data);
};
