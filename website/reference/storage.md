# Storage

Choose storage based on the lifetime and shape of the data. `sessionStorage` lasts for the current process; `localStorage` persists strings across restarts. For structured or larger data, Rendrix also exposes native database and key-value APIs; consult the [type declarations](https://github.com/ByteTheDev/Rendrix/blob/main/packages/types/index.d.ts) and [compatibility matrix](compatibility.md) for the target and permissions involved.

## Save and restore a setting

```ts
localStorage.setItem("theme", "dark");
const theme = localStorage.getItem("theme") ?? "light";
localStorage.removeItem("theme");
```

Values are strings. Serialize structured values explicitly with `JSON.stringify` and handle invalid or older data when parsing it. `setItem` can throw, including when the quota is exceeded; handle the error when losing a change would matter. Do not put credentials in localStorage: the data is not encrypted.

## Location and quota

On native targets, durable localStorage uses an app-specific SQLite database. The app name determines the directory; changing it can make existing data appear missing. Windows uses `%LOCALAPPDATA%\Rendrix\<app name>\storage.db`. Linux and macOS use `$XDG_DATA_HOME/Rendrix/<app name>/storage.db`, or `$HOME/.local/share/Rendrix/<app name>/storage.db` when XDG_DATA_HOME is unset. Mobile uses the app's private data directory. `RENDRIX_STORAGE_DIR` overrides the base directory. The web target uses browser-owned storage.

The engine's localStorage quota is 5 MiB per app, counted as UTF-8 bytes in keys and values. `rendrix.store.quota` and `rendrix.store.usage()` report quota and usage. There are no cross-window storage events or cross-process change notifications; separate instances may not see one another's changes until restart.

## Database and credentials

External SQLite files require `permissions.db` and appropriate filesystem access; in-memory databases and app-private KV storage have different gates. The OS credential API requires `permissions.keychain` and may be unavailable on a given platform. See [Safety and permissions](safety.md) before choosing a storage mechanism, and the repository's [storage design](https://github.com/ByteTheDev/Rendrix/blob/main/docs/STORAGE.md) for migration and implementation details.
