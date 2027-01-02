export interface StoreIdentity {
  name: string;
  publisher: string;
  publisherName: string;
}

export const TEST_IDENTITY: StoreIdentity;
export function storeVersion(version: string, test?: boolean): string;
export function storeIdentity(environment: Record<string, string | undefined>): StoreIdentity;
export function storeManifest(identity: StoreIdentity, version: string): string;
