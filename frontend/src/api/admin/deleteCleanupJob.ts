import { axiosInstance } from '@/api/axios.ts';
import { SUBDOMAIN_ADMIN_BASE } from '../../lib/schemas.ts';

export default async (id: number): Promise<void> => {
  await axiosInstance.delete(`${SUBDOMAIN_ADMIN_BASE}/cleanup/${id}`);
};
