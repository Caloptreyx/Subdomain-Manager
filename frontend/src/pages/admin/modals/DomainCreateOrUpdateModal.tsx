import { ModalProps } from '@mantine/core';
import { useQuery } from '@tanstack/react-query';
import { zod4Resolver } from 'mantine-form-zod-resolver';
import { useMemo } from 'react';
import { z } from 'zod';
import getAllEggs from '@/api/admin/nests/getAllEggs.ts';
import Button from '@/elements/buttons/Button.tsx';
import { AdminCan } from '@/elements/Can.tsx';
import MultiSelect from '@/elements/input/MultiSelect.tsx';
import PasswordInput from '@/elements/input/PasswordInput.tsx';
import Select from '@/elements/input/Select.tsx';
import TextInput from '@/elements/input/TextInput.tsx';
import Stack from '@/elements/layout/Stack.tsx';
import FormModal from '@/elements/modals/FormModal.tsx';
import { ModalFooter } from '@/elements/modals/Modal.tsx';
import Text from '@/elements/typography/Text.tsx';
import { queryKeys } from '@/lib/queryKeys.ts';
import { useModalForm } from '@/plugins/form/useModalForm.ts';
import { useAdminCan } from '@/plugins/usePermissions.ts';
import { useTranslations } from '@/providers/TranslationProvider.tsx';
import type { Domain } from '../../../lib/schemas.ts';
import createDomain from '../../../api/admin/createDomain.ts';
import updateDomain from '../../../api/admin/updateDomain.ts';
import { useExtTranslations } from '../../../translations.ts';

type DomainFormValues = {
  domain: string;
  provider: 'cloudflare' | 'bunny' | 'powerdns';
  zoneId: string;
  // PowerDNS only; the URL and key are stored together as one credential,
  // so they can only be changed together.
  apiUrl: string;
  credential: string;
  allowedNestUuids: string[];
  allowedEggUuids: string[];
};

const emptyValues: DomainFormValues = {
  domain: '',
  provider: 'cloudflare',
  zoneId: '',
  apiUrl: '',
  credential: '',
  allowedNestUuids: [],
  allowedEggUuids: [],
};

function packCredential(values: DomainFormValues): string {
  const credential = values.credential.trim();
  if (!credential || values.provider !== 'powerdns') {
    return credential;
  }
  return JSON.stringify({ api_url: values.apiUrl.trim(), api_key: credential });
}

export default function DomainCreateOrUpdateModal({
  domain,
  onSaved,
  onClose,
  ...props
}: ModalProps & {
  domain: Domain | null;
  onSaved: () => void;
  onClose: () => void;
}) {
  const { t } = useTranslations();
  const { t: tExt } = useExtTranslations();
  const canReadEggs = useAdminCan('nests.read');

  const editing = domain !== null;
  const requiredMessage = tExt('pages.admin.subdomains.domains.modal.form.required', {});

  const { data: eggGroups } = useQuery({
    queryKey: queryKeys.admin.eggs.grouped(),
    queryFn: () => getAllEggs(),
    enabled: props.opened && canReadEggs,
  });

  const { nestOptions, eggOptions } = useMemo(() => {
    const nestMap = new Map<string, string>();
    const eggKnown = new Set<string>();

    const nestOptions = (eggGroups ?? []).map((group) => {
      nestMap.set(group.nest.uuid, group.nest.name);
      return { value: group.nest.uuid, label: group.nest.name };
    });

    for (const uuid of domain?.allowedNestUuids ?? []) {
      if (!nestMap.has(uuid)) {
        nestOptions.push({ value: uuid, label: uuid });
      }
    }

    const eggOptions = (eggGroups ?? [])
      .map((group) => ({
        group: group.nest.name,
        items: group.eggs.map((egg) => {
          eggKnown.add(egg.uuid);
          return { value: egg.uuid, label: egg.name };
        }),
      }))
      .filter((group) => group.items.length > 0);

    const unknownEggs = (domain?.allowedEggUuids ?? []).filter((uuid) => !eggKnown.has(uuid));
    if (unknownEggs.length > 0) {
      eggOptions.push({
        group: 'Other',
        items: unknownEggs.map((uuid) => ({ value: uuid, label: uuid })),
      });
    }

    return { nestOptions, eggOptions };
  }, [eggGroups, domain]);

  const domainFormSchema = useMemo(
    () =>
      z
        .object({
          domain: z.string().trim().min(1, requiredMessage),
          provider: z.enum(['cloudflare', 'bunny', 'powerdns']),
          zoneId: z.string().trim().min(1, requiredMessage),
          apiUrl: z.string(),
          credential: z.string(),
          allowedNestUuids: z.array(z.string()),
          allowedEggUuids: z.array(z.string()),
        })
        .superRefine((values, ctx) => {
          const credentialRequired = !editing || values.provider !== domain?.provider;
          const hasCredential = values.credential.trim().length > 0;
          const hasApiUrl = values.apiUrl.trim().length > 0;

          if (credentialRequired && !hasCredential) {
            ctx.addIssue({
              code: 'custom',
              path: ['credential'],
              message: requiredMessage,
            });
          }

          if (values.provider === 'powerdns') {
            if ((credentialRequired || hasCredential) && !hasApiUrl) {
              ctx.addIssue({
                code: 'custom',
                path: ['apiUrl'],
                message: requiredMessage,
              });
            }
            if (hasApiUrl && !hasCredential) {
              ctx.addIssue({
                code: 'custom',
                path: ['credential'],
                message: requiredMessage,
              });
            }
          }
        }),
    [editing, domain?.provider, requiredMessage],
  );

  const { form, handleClose, handleSubmit, loading, isDirty } = useModalForm<DomainFormValues>({
    validate: zod4Resolver(domainFormSchema),
    initialValues: emptyValues,
    opened: props.opened,
    onClose,
    hydrate: () =>
      domain
        ? {
            domain: domain.domain,
            provider: domain.provider,
            zoneId: domain.zoneId,
            apiUrl: '',
            credential: '',
            allowedNestUuids: domain.allowedNestUuids,
            allowedEggUuids: domain.allowedEggUuids,
          }
        : undefined,
    onSubmit: async (values) => {
      const credential = packCredential(values);
      if (editing) {
        await updateDomain(domain.uuid, {
          domain: values.domain.trim(),
          provider: values.provider,
          zoneId: values.zoneId.trim(),
          allowedNestUuids: values.allowedNestUuids,
          allowedEggUuids: values.allowedEggUuids,
          ...(credential ? { credential } : {}),
        });
      } else {
        await createDomain({
          domain: values.domain.trim(),
          provider: values.provider,
          zoneId: values.zoneId.trim(),
          credential,
          allowedNestUuids: values.allowedNestUuids,
          allowedEggUuids: values.allowedEggUuids,
        });
      }
      onSaved();
    },
  });

  const provider = form.getValues().provider;
  const credentialRequired = !editing || provider !== domain?.provider;

  return (
    <FormModal
      size='lg'
      {...props}
      title={
        editing
          ? tExt('pages.admin.subdomains.domains.modal.titleEdit', {})
          : tExt('pages.admin.subdomains.domains.modal.titleCreate', {})
      }
      onSubmit={handleSubmit}
      isDirty={isDirty}
      loading={loading}
      onClose={handleClose}
    >
      <Stack gap='md'>
        <TextInput
          withAsterisk
          label={tExt('pages.admin.subdomains.domains.modal.form.domain', {})}
          {...form.getInputProps('domain')}
        />

        <Select
          withAsterisk
          label={tExt('pages.admin.subdomains.domains.modal.form.provider', {})}
          data={[
            {
              value: 'cloudflare',
              label: tExt('pages.admin.subdomains.domains.provider.cloudflare', {}),
            },
            { value: 'bunny', label: tExt('pages.admin.subdomains.domains.provider.bunny', {}) },
            { value: 'powerdns', label: tExt('pages.admin.subdomains.domains.provider.powerdns', {}) },
          ]}
          allowDeselect={false}
          {...form.getInputProps('provider')}
        />

        <TextInput
          withAsterisk
          label={
            provider === 'powerdns'
              ? tExt('pages.admin.subdomains.domains.modal.form.zoneName', {})
              : tExt('pages.admin.subdomains.domains.modal.form.zoneId', {})
          }
          description={
            provider === 'powerdns'
              ? tExt('pages.admin.subdomains.domains.modal.form.zoneIdPowerdns', {})
              : provider === 'bunny'
                ? tExt('pages.admin.subdomains.domains.modal.form.zoneIdBunny', {})
                : tExt('pages.admin.subdomains.domains.modal.form.zoneIdCloudflare', {})
          }
          {...form.getInputProps('zoneId')}
        />

        {provider === 'powerdns' && (
          <TextInput
            withAsterisk={credentialRequired}
            label={tExt('pages.admin.subdomains.domains.modal.form.apiUrl', {})}
            description={tExt('pages.admin.subdomains.domains.modal.form.apiUrlPowerdns', {})}
            placeholder={
              credentialRequired ? undefined : tExt('pages.admin.subdomains.domains.modal.form.apiUrlKeep', {})
            }
            {...form.getInputProps('apiUrl')}
          />
        )}

        <PasswordInput
          withAsterisk={credentialRequired}
          label={
            provider === 'cloudflare'
              ? tExt('pages.admin.subdomains.domains.modal.form.credential', {})
              : tExt('pages.admin.subdomains.domains.modal.form.credentialApiKey', {})
          }
          placeholder={
            credentialRequired ? undefined : tExt('pages.admin.subdomains.domains.modal.form.credentialKeep', {})
          }
          {...form.getInputProps('credential')}
        />

        {canReadEggs && (
          <Stack gap='xs'>
            <MultiSelect
              label={tExt('pages.admin.subdomains.domains.modal.form.allowedNests', {})}
              placeholder={tExt('pages.admin.subdomains.domains.modal.form.allowedNestsPlaceholder', {})}
              data={nestOptions}
              searchable
              clearable
              {...form.getInputProps('allowedNestUuids')}
            />
            <MultiSelect
              label={tExt('pages.admin.subdomains.domains.modal.form.allowedEggs', {})}
              placeholder={tExt('pages.admin.subdomains.domains.modal.form.allowedEggsPlaceholder', {})}
              data={eggOptions}
              searchable
              clearable
              {...form.getInputProps('allowedEggUuids')}
            />
            <Text size='xs' c='dimmed'>
              {tExt('pages.admin.subdomains.domains.modal.form.scopeDescription', {})}
            </Text>
          </Stack>
        )}

        <ModalFooter>
          <AdminCan action='subdomains.manage' cantSave>
            <Button type='submit' loading={loading} disabled={!form.isValid() || (editing && !isDirty)}>
              {editing
                ? tExt('pages.admin.subdomains.domains.button.edit', {})
                : tExt('pages.admin.subdomains.domains.button.add', {})}
            </Button>
          </AdminCan>
          <Button variant='default' onClick={handleClose}>
            {t('common.button.cancel', {})}
          </Button>
        </ModalFooter>
      </Stack>
    </FormModal>
  );
}
