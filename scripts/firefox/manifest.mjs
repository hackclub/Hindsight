// The extension's manifest for Firefox and the browsers made from it, from Chrome's.

/** The extension's id on addons.mozilla.org. It can never change. */
export const ID = 'hindsight@hackclub.com';

export function forFirefox({ key: _key, minimum_chrome_version: _version, background, ...rest }) {
  return {
    ...rest,
    // Firefox has no service workers for extensions. It runs the same file as an event page.
    background: { scripts: [background.service_worker], type: background.type },
    browser_specific_settings: {
      gecko: {
        id: ID,
        // The first one that asks about data_collection_permissions when you add an extension.
        strict_min_version: '140.0',
        // A local page's port and path go to the Hindsight app, which is outside the browser.
        data_collection_permissions: { required: ['browsingActivity'] },
      },
    },
  };
}
