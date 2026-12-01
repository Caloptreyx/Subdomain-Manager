import { z } from 'zod';
import { axiosInstance } from '@/api/axios.ts';
import { parseFromApi, serializeForApi } from '@/lib/serialization/api-transform.ts';
import { type AdminSubdomain, adminSubdomainSchema, SUBDOMAIN_ADMIN_BASE } from '../../lib/schemas.ts';

export const adminUpdateSubdomainSchema = z.object({
  allocationUuid: z.string(),
});

export default async (subdomainUuid: string, allocationUuid: string): Promise<AdminSubdomain> => {
  const { data } = await axiosInstance.patch(
    `${SUBDOMAIN_ADMIN_BASE}/subdomains/${subdomainUuid}`,
    serializeForApi(adminUpdateSubdomainSchema, { allocationUuid }),
  );
  return parseFromApi(adminSubdomainSchema, data.subdomain);
};
