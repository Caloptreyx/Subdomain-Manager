import { faGlobe } from '@fortawesome/free-solid-svg-icons';
import { FontAwesomeIcon } from '@fortawesome/react-fontawesome';
import { Extension, ExtensionContext } from 'shared';
import { z } from 'zod';
import { type FieldDef, insertFieldsAfter } from '@/elements/form-engine/index.ts';
import AllocationSubdomainAction from './components/AllocationSubdomainAction.tsx';
import AdminConfigurationPage from './pages/admin/AdminConfigurationPage.tsx';
import ServerSubdomainsPage from './pages/server/ServerSubdomainsPage.tsx';
import { getExtTranslations } from './translations.ts';

const optionalNonNegativeInt = (v: unknown) => (v === '' || v === null || v === undefined ? undefined : Number(v));

class CaloptreyxSubdomainsExtension extends Extension {
  public cardConfigurationPage: React.FC | null = AdminConfigurationPage;
  public cardIcon = <FontAwesomeIcon icon={faGlobe} />;

  public initialize(ctx: ExtensionContext): void {
    ctx.extensionRegistry.enterRoutes((routes) =>
      routes.addServerRoute({
        name: () => getExtTranslations().t('pages.server.subdomains.title', {}),
        icon: faGlobe,
        path: '/subdomains',
        element: ServerSubdomainsPage,
        permission: 'subdomains.read',
      }),
    );

    ctx.extensionRegistry.enterPages((pages) =>
      pages.enterServer((server) =>
        server.enterNetwork((network) =>
          network.enterAllocationContextMenu((menu) => menu.addComponentItemInterceptor(AllocationSubdomainAction)),
        ),
      ),
    );

    ctx.extensionRegistry.enterPermissionIcons((icons) =>
      icons
        .addServerPermissionIcon('subdomains', <FontAwesomeIcon icon={faGlobe} />)
        .addAdminPermissionIcon('subdomains', <FontAwesomeIcon icon={faGlobe} />),
    );

    ctx.extensionRegistry.enterForms((forms) => {
      // Leave `subdomains` unset on create so the backend applies the configured `default_limit`
      // whenever the admin does not enter an explicit override.
      forms.extend('admin.servers.create', {
        zodShape: {
          featureLimits: z.object({
            subdomains: z.preprocess(optionalNonNegativeInt, z.number().int().min(0).optional()),
          }),
        },
        initialValues: {
          featureLimits: {
            subdomains: '',
          },
        },
        transform: (fields) =>
          insertFieldsAfter(fields, 'featureLimits.schedules', {
            type: 'number',
            name: 'featureLimits.subdomains',
            label: () => getExtTranslations().t('serverForm.subdomainsLimit', {}),
            description: () => getExtTranslations().t('serverForm.subdomainsLimitDefaultDescription', {}),
            required: false,
            props: {
              placeholder: getExtTranslations().t('serverForm.subdomainsLimitDefaultPlaceholder', {}),
              min: 0,
              allowDecimal: false,
            },
          } satisfies FieldDef),
      });

      forms.extend('admin.servers.update', {
        zodShape: {
          featureLimits: z.object({
            subdomains: z.number().int().min(0),
          }),
        },
        initialValues: {
          featureLimits: {
            subdomains: 0,
          },
        },
        transform: (fields) =>
          insertFieldsAfter(fields, 'featureLimits.schedules', {
            type: 'number',
            name: 'featureLimits.subdomains',
            label: () => getExtTranslations().t('serverForm.subdomainsLimit', {}),
            description: () => getExtTranslations().t('serverForm.subdomainsLimitDescription', {}),
            required: true,
            props: { placeholder: '0', min: 0, allowDecimal: false },
          } satisfies FieldDef),
      });
    });
  }
}

export default new CaloptreyxSubdomainsExtension();
