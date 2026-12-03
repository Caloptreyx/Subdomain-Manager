import { z } from 'zod';
import { axiosInstance } from '@/api/axios.ts';
import { parseFromApi, serializeForApi } from '@/lib/serialization/api-transform.ts';
import { type AdminSubdomain, adminSubdomainSchema, SUBDOMAIN_ADMIN_BASE } from '../../lib/schemas.ts';

export const adminUpdateSubdomainSchema = z.object({
  name: z.string().min(1).optional(),
  domainUuid: z.string().optional(),
  allocationUuid: z.string().optional(),
});

export default async (
  subdomainUuid: string,
  payload: z.infer<typeof adminUpdateSubdomainSchema>,
): Promise<AdminSubdomain> => {
  const { data } = await axiosInstance.patch(
    `${SUBDOMAIN_ADMIN_BASE}/subdomains/${subdomainUuid}`,
    serializeForApi(adminUpdateSubdomainSchema, payload),
  );
  return parseFromApi(adminSubdomainSchema, data.subdomain);
};
