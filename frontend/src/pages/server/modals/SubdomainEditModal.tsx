import { ModalProps } from '@mantine/core';
import { useQuery } from '@tanstack/react-query';
import { useEffect, useMemo, useState } from 'react';
import { z } from 'zod';
import { httpErrorToHuman } from '@/api/axios.ts';
import Button from '@/elements/buttons/Button.tsx';
import Select from '@/elements/input/Select.tsx';
import TextInput from '@/elements/input/TextInput.tsx';
import Stack from '@/elements/layout/Stack.tsx';
import FormModal from '@/elements/modals/FormModal.tsx';
import { ModalFooter } from '@/elements/modals/Modal.tsx';
import Code from '@/elements/typography/Code.tsx';
import Text from '@/elements/typography/Text.tsx';
import { useToast } from '@/providers/ToastProvider.tsx';
import { useTranslations } from '@/providers/TranslationProvider.tsx';
import getDomains from '../../../api/admin/getDomains.ts';
import AllocationSelect from '../../../components/AllocationSelect.tsx';
import DnsPreviewBox, { AvailabilityIndicator, useSubdomainCheck } from '../../../components/DnsPreviewBox.tsx';
import { domainRefSchema, type Subdomain, SUBDOMAIN_NAME_REGEX } from '../../../lib/schemas.ts';
import { useExtTranslations } from '../../../translations.ts';

export interface SubdomainEditPayload {
  name?: string;
  domainUuid?: string;
  allocationUuid?: string;
}

export default function SubdomainEditModal({
  serverUuid,
  subdomain,
  domains = [],
  admin = false,
  update,
  onChanged,
  ...props
}: ModalProps & {
  serverUuid: string;
  subdomain: Subdomain;
  domains?: z.infer<typeof domainRefSchema>[];
  admin?: boolean;
  update: (payload: SubdomainEditPayload) => Promise<unknown>;
  onChanged: () => void;
}) {
  const { t } = useTranslations();
  const { t: tExt, tReact: tExtReact } = useExtTranslations();
  const { addToast } = useToast();

  const currentAllocationUuid = subdomain.allocation?.uuid ?? null;

  const [loading, setLoading] = useState(false);
  const [domainUuid, setDomainUuid] = useState<string | null>(subdomain.domain.uuid);
  const [name, setName] = useState(subdomain.name);
  const [allocationUuid, setAllocationUuid] = useState<string | null>(currentAllocationUuid);

  const { data: adminDomains } = useQuery({
    queryKey: ['dev.caloptreyx.subdomains', 'admin', 'domains'],
    queryFn: () => getDomains(),
    enabled: admin && props.opened,
  });

  useEffect(() => {
    if (props.opened) {
      setDomainUuid(subdomain.domain.uuid);
      setName(subdomain.name);
      setAllocationUuid(currentAllocationUuid);
    }
  }, [props.opened, subdomain.domain.uuid, subdomain.name, currentAllocationUuid]);

  const domainOptions = useMemo(() => {
    const base = admin
      ? (adminDomains ?? [])
          .filter((domain) => domain.enabled)
          .map((domain) => ({ uuid: domain.uuid, domain: domain.domain }))
      : domains;

    const map = new Map<string, string>();
    for (const d of base) {
      map.set(d.uuid, d.domain);
    }
    if (!map.has(subdomain.domain.uuid)) {
      map.set(subdomain.domain.uuid, subdomain.domain.domain);
    }
    return [...map.entries()].map(([uuid, domain]) => ({ uuid, domain }));
  }, [admin, adminDomains, domains, subdomain.domain]);

  const normalizedName = name.trim().toLowerCase();
  const nameValid = SUBDOMAIN_NAME_REGEX.test(normalizedName);
  const selectedDomain = useMemo(
    () => domainOptions.find((domain) => domain.uuid === domainUuid) ?? null,
    [domainOptions, domainUuid],
  );

  const nameChanged = normalizedName !== subdomain.name;
  const domainChanged = domainUuid !== subdomain.domain.uuid;
  const allocationChanged = allocationUuid !== currentAllocationUuid;
  const changed = nameChanged || domainChanged || allocationChanged;

  const check = useSubdomainCheck({
    enabled: props.opened && !admin && (nameChanged || domainChanged || allocationChanged),
    serverUuid,
    domainUuid,
    name: normalizedName,
    allocationUuid,
    excludeSubdomainUuid: subdomain.uuid,
  });

  const needsCheckPass = !admin && (nameChanged || domainChanged);
  const checkBlocked =
    !admin &&
    (check.checking ||
      check.error !== null ||
      (check.result !== null && !check.result.available) ||
      (needsCheckPass && !check.result?.available));

  const submitDisabled = !changed || !domainUuid || !nameValid || !allocationUuid || checkBlocked;

  const doUpdate = async () => {
    if (submitDisabled || loading) return;
    setLoading(true);

    try {
      const payload: SubdomainEditPayload = {};
      if (nameChanged) payload.name = normalizedName;
      if (domainChanged) payload.domainUuid = domainUuid;
      if (allocationChanged || !currentAllocationUuid) payload.allocationUuid = allocationUuid;

      await update(payload);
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
      size='lg'
      {...props}
      title={tExt('pages.server.subdomains.modal.edit.title', {})}
      onSubmit={(e) => {
        e.preventDefault();
        doUpdate();
      }}
    >
      <Stack gap='md'>
        <Text size='sm' c='dimmed'>
          {tExt('pages.server.subdomains.modal.edit.content', { fqdn: subdomain.fqdn })}
        </Text>

        <Select
          withAsterisk
          label={tExt('pages.server.subdomains.modal.create.domain', {})}
          data={domainOptions.map((domain) => ({ label: domain.domain, value: domain.uuid }))}
          value={domainUuid}
          onChange={setDomainUuid}
          allowDeselect={false}
        />

        <TextInput
          withAsterisk
          label={tExt('pages.server.subdomains.modal.create.name', {})}
          description={tExt('pages.server.subdomains.modal.create.nameDescription', {})}
          value={name}
          onChange={(e) => setName(e.target.value)}
          error={
            name.length > 0 && !nameValid
              ? tExt('pages.server.subdomains.modal.create.nameDescription', {})
              : !admin && check.result && !check.result.available
                ? (check.result.reason ?? true)
                : undefined
          }
        />

        {normalizedName.length > 0 && nameValid && selectedDomain && (
          <Stack gap='xs'>
            <Text size='sm' c='dimmed'>
              {tExtReact('pages.server.subdomains.modal.create.preview', {
                fqdn: (
                  <Code>
                    {normalizedName}.{selectedDomain.domain}
                  </Code>
                ),
              })}
            </Text>
            {!admin && (nameChanged || domainChanged) && <AvailabilityIndicator state={check} />}
          </Stack>
        )}

        <AllocationSelect
          withAsterisk
          label={tExt('pages.server.subdomains.modal.create.allocation', {})}
          serverUuid={serverUuid}
          admin={admin}
          selectedAllocation={subdomain.allocation}
          value={allocationUuid}
          onChange={setAllocationUuid}
        />

        {!admin && check.result?.available && check.result.records.length > 0 && (
          <DnsPreviewBox records={check.result.records} />
        )}

        <ModalFooter>
          <Button type='submit' loading={loading} disabled={submitDisabled}>
            {tExt('pages.server.subdomains.button.save', {})}
          </Button>
          <Button variant='default' onClick={props.onClose}>
            {t('common.button.cancel', {})}
          </Button>
        </ModalFooter>
      </Stack>
    </FormModal>
  );
}
