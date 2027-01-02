# Microsoft Store

The **Packages** workflow builds an MSIX package for the Store and tests a
locally signed copy. The Store signs the uploaded package for free and installs
updates itself, so this version does not look for updates.

1. Reserve the name in [Partner Center](https://partner.microsoft.com/dashboard).
2. Open **Product identity** and add these repository variables (they are not
   secret) under **Settings > Secrets and variables > Actions > Variables**:

   | Variable | Value in Partner Center |
   | --- | --- |
   | `STORE_IDENTITY_NAME` | `Package/Identity/Name` |
   | `STORE_PUBLISHER` | `Package/Identity/Publisher`, starts with `CN=` |
   | `STORE_PUBLISHER_NAME` | `Package/Properties/PublisherDisplayName` |

3. Run the **Packages** workflow on `main` and download the
   `mongog-microsoft-store` artifact within a day. Without the variables the
   file name contains `TEST`, and the Store does not accept it.
4. Upload the `.msix` file in Partner Center. Every submission needs a higher
   version than the last one.

## Saved data

The Store version keeps its data in its own folder. When it first starts, it
copies the connections and settings of the normal Windows version. After that
the two versions are separate. Uninstalling the Store version deletes its data.
