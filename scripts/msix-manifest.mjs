/** The manifest of the Microsoft Store package. */

/** Used until the Store identity is known, and for test packages. */
export const TEST_IDENTITY = { name: 'MongoG.Test', publisher: 'CN=MongoG Test', publisherName: 'MongoG Test' };

/** The Store sets the last number itself and does not accept versions below 1. */
export function storeVersion(version, test = false) {
  const match = /^(\d+)\.(\d+)\.(\d+)$/u.exec(version);
  if (!match) throw new Error(`The Store needs a version like 1.2.3, not ${version}.`);
  const [major, minor, patch] = match.slice(1).map(Number);
  if (major === 0 && !test) throw new Error(`The Store needs version 1.0.0 or later, not ${version}.`);
  return `${Math.max(major, 1)}.${minor}.${patch}.0`;
}

/** Reads the values of Partner Center > Product identity. */
export function storeIdentity(environment) {
  const names = ['STORE_IDENTITY_NAME', 'STORE_PUBLISHER', 'STORE_PUBLISHER_NAME'];
  const values = names.map((name) => environment[name]?.trim() || undefined);
  if (values.every((value) => value === undefined)) return TEST_IDENTITY;
  const missing = names.filter((_, index) => values[index] === undefined);
  if (missing.length > 0) throw new Error(`Set ${missing.join(' and ')} too.`);
  const [name, publisher, publisherName] = values;
  if (!publisher.startsWith('CN=')) throw new Error('STORE_PUBLISHER must start with CN=.');
  return { name, publisher, publisherName };
}

const escape = (text) => text.replace(/[&<>"]/gu, (character) => `&#${character.charCodeAt(0)};`);

export function storeManifest(identity, version) {
  return `<?xml version="1.0" encoding="utf-8"?>
<Package
  xmlns="http://schemas.microsoft.com/appx/manifest/foundation/windows10"
  xmlns:uap="http://schemas.microsoft.com/appx/manifest/uap/windows10"
  xmlns:rescap="http://schemas.microsoft.com/appx/manifest/foundation/windows10/restrictedcapabilities"
  IgnorableNamespaces="uap rescap">
  <Identity Name="${escape(identity.name)}" Publisher="${escape(identity.publisher)}" Version="${version}" ProcessorArchitecture="x64" />
  <Properties>
    <DisplayName>MongoG</DisplayName>
    <PublisherDisplayName>${escape(identity.publisherName)}</PublisherDisplayName>
    <Logo>Assets\\StoreLogo.png</Logo>
  </Properties>
  <Dependencies>
    <TargetDeviceFamily Name="Windows.Desktop" MinVersion="10.0.17763.0" MaxVersionTested="10.0.26100.0" />
  </Dependencies>
  <Resources>
    <Resource Language="en-us" />
  </Resources>
  <Applications>
    <Application Id="App" Executable="mongog.exe" EntryPoint="Windows.FullTrustApplication">
      <uap:VisualElements
        DisplayName="MongoG"
        Description="MongoDB desktop client"
        BackgroundColor="transparent"
        Square150x150Logo="Assets\\Square150x150Logo.png"
        Square44x44Logo="Assets\\Square44x44Logo.png" />
    </Application>
  </Applications>
  <Capabilities>
    <rescap:Capability Name="runFullTrust" />
  </Capabilities>
</Package>
`;
}
