import { axiosInstance } from '@/api/axios.ts';
import { parseFromApi } from '@/lib/serialization/api-transform.ts';
import { type CleanupJob, cleanupJobSchema, SUBDOMAIN_ADMIN_BASE } from '../../lib/schemas.ts';

export default async (): Promise<CleanupJob[]> => {
  const { data } = await axiosInstance.get(`${SUBDOMAIN_ADMIN_BASE}/cleanup`);
  return data.jobs.map((job: unknown) => parseFromApi(cleanupJobSchema, job));
};
