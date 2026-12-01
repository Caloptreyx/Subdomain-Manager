import { ModalProps } from '@mantine/core';
import { useEffect, useState } from 'react';
import { httpErrorToHuman } from '@/api/axios.ts';
import Button from '@/elements/buttons/Button.tsx';
import Stack from '@/elements/layout/Stack.tsx';
import FormModal from '@/elements/modals/FormModal.tsx';
import { ModalFooter } from '@/elements/modals/Modal.tsx';
import Text from '@/elements/typography/Text.tsx';
import { useToast } from '@/providers/ToastProvider.tsx';
import { useTranslations } from '@/providers/TranslationProvider.tsx';
import type { Subdomain } from '../../../lib/schemas.ts';
import AllocationSelect from '../../../components/AllocationSelect.tsx';
import { useExtTranslations } from '../../../translations.ts';

export default function SubdomainAllocationModal({
  serverUuid,
  subdomain,
  admin = false,
  update,
  onChanged,
  ...props
}: ModalProps & {
  serverUuid: string;
  subdomain: Subdomain;
  admin?: boolean;
  update: (allocationUuid: string) => Promise<unknown>;
  onChanged: () => void;
}) {
  const { t } = useTranslations();
  const { t: tExt } = useExtTranslations();
  const { addToast } = useToast();

  const currentAllocationUuid = subdomain.allocation?.uuid ?? null;

  const [loading, setLoading] = useState(false);
  const [allocationUuid, setAllocationUuid] = useState<string | null>(currentAllocationUuid);

  useEffect(() => {
    if (props.opened) {
      setAllocationUuid(currentAllocationUuid);
    } else {
      setAllocationUuid(null);
    }
  }, [props.opened, currentAllocationUuid]);

  const unchanged = !allocationUuid || allocationUuid === currentAllocationUuid;

  const doUpdate = async () => {
    if (unchanged || loading) return;
    setLoading(true);

    try {
      await update(allocationUuid);
      addToast(tExt('pages.server.subdomains.toast.updated', {}), 'success');
      onChanged();
      props.onClose();
    } catch (msg) {
      addToast(httpErrorToHuman(msg), 'error');
    }
    setLoading(false);
  };

  return (
    <FormModal
      {...props}
      title={tExt('pages.server.subdomains.modal.changeAllocation.title', {})}
      onSubmit={(e) => {
        e.preventDefault();
        doUpdate();
      }}
    >
      <Stack gap='md'>
        <Text size='sm' c='dimmed'>
          {tExt('pages.server.subdomains.modal.changeAllocation.content', { fqdn: subdomain.fqdn })}
        </Text>

        <AllocationSelect
          withAsterisk
          label={tExt('pages.server.subdomains.modal.create.allocation', {})}
          serverUuid={serverUuid}
          admin={admin}
          selectedAllocation={subdomain.allocation}
          disabledValues={currentAllocationUuid ? [currentAllocationUuid] : undefined}
          value={allocationUuid}
          onChange={setAllocationUuid}
        />

        <ModalFooter>
          <Button type='submit' loading={loading} disabled={unchanged}>
            {tExt('pages.server.subdomains.button.changeAllocation', {})}
          </Button>
          <Button variant='default' onClick={props.onClose}>
            {t('common.button.cancel', {})}
          </Button>
        </ModalFooter>
      </Stack>
    </FormModal>
  );
}
