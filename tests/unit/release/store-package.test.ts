import { describe, expect, it } from 'vitest';
import { storeIdentity, storeManifest, storeVersion, TEST_IDENTITY } from '../../../scripts/msix-manifest.mjs';

describe('Microsoft Store package', () => {
  it('uses versions that the Store accepts', () => {
    expect(storeVersion('1.7.0')).toBe('1.7.0.0');
    expect(storeVersion('0.1.0', true)).toBe('1.1.0.0');
    expect(() => storeVersion('0.1.0')).toThrow(/1\.0\.0 or later/u);
    expect(() => storeVersion('1.0.0-beta')).toThrow(/1\.2\.3/u);
  });

  it('needs the whole identity or none', () => {
    expect(storeIdentity({ STORE_PUBLISHER: ' ' })).toBe(TEST_IDENTITY);
    expect(() => storeIdentity({ STORE_IDENTITY_NAME: '1.App' })).toThrow('Set STORE_PUBLISHER and STORE_PUBLISHER_NAME too.');
    const identity = { STORE_IDENTITY_NAME: '1.App', STORE_PUBLISHER: 'CN=A', STORE_PUBLISHER_NAME: 'A & B' };
    expect(storeManifest(storeIdentity(identity), '1.0.0.0')).toContain('<PublisherDisplayName>A &#38; B</PublisherDisplayName>');
    expect(() => storeIdentity({ ...identity, STORE_PUBLISHER: 'A' })).toThrow('CN=');
  });
});
