# Ferrite accounts and migration

Open Settings → Accounts, import and encrypted vault in a normal desktop window. Imports work without an account. Use a separate Ferrite work or personal profile for each set of data. Signing in does not switch local profiles.

## Import

* Choose a browser bookmarks HTML export. Folder hierarchy is flattened. Each import sends up to 1,500 unique web links.
* Choose a Chrome Takeout Browser History JSON file. Ferrite keeps up to 300 total history entries. Imported history is stored locally even when automatic history recording is off.
* Create or unlock a vault and choose Import passwords (CSV). Use an unzipped UTF-8 export containing URL, Username and Password columns. Keep the original until you verify the import, then remove the plaintext CSV from the device and any synced folders. Passwords go to the selected vault. Bookmarks and history go to the local unencrypted profile.
* Export files must be 16 MB or smaller. Unsupported entries are skipped. Only HTTP and HTTPS addresses are accepted. Ferrite keeps existing entries. Passkeys, cookies, payment cards, verification codes and password notes are excluded.

## Configure optional sign-in

This implementation uses a Supabase Auth project for identity. The operator must own a project and register Ferrite with each provider. Enable Google, Azure (Microsoft) and Apple under Authentication → Providers. Set each provider's callback to the HTTPS callback shown in the project dashboard. Keep provider secrets in the dashboard.

Allow the exact desktop return URL http://127.0.0.1:48765/callback in Authentication → URL Configuration. Before launching Ferrite, set GROVE_AUTH_PROJECT to the 20-character project reference and GROVE_AUTH_PUBLISHABLE_KEY to its sb_publishable_ key. Never distribute a service role or secret key.

The system browser handles sign-in. The identity service receives sign-in information. Ferrite displays the returned email until expiry, sign-out or window closure. Ferrite discards tokens after retrieving identity. Sign-out clears the local identity only. Provider sessions may remain active in the system browser. Sign-in does not unlock the vault, transfer browser data or enable cloud sync.

Run test_vault.py with Ferrite's virtual environment to check the import UI and encrypted round trip using synthetic data.


## Direct storage APIs

Open Widgets → Cloud files. Google Drive and Microsoft OneDrive use independent read-only OAuth grants. The account window and Supabase are not required. The Drive and OneDrive website shortcuts remain available separately.

* Google — enable Google Drive API, configure OAuth consent and create a Desktop app client. Set GROVE_GOOGLE_CLIENT_ID and, when issued, GROVE_GOOGLE_CLIENT_SECRET in the process environment before launching Ferrite. Add the account as a test user while the app is in testing. Ferrite requests https://www.googleapis.com/auth/drive.readonly and uses the system browser with a loopback callback. See https://developers.google.com/identity/protocols/oauth2/native-app
* Microsoft — register an application in Entra with the required personal or organisational account audience, enable public client flows and add Microsoft Graph delegated Files.Read permission. Set GROVE_MICROSOFT_CLIENT_ID before starting Ferrite. Choose OneDrive and enter the displayed code at Microsoft's device login page. See https://learn.microsoft.com/en-us/graph/api/driveitem-list-children
* Navigate folders and use Load more for later pages. Filter searches the loaded file names only. Choose Save a copy for a local download or Export PDF for Google Docs, Sheets and Slides. Choose a fresh filename. Transfers are capped at 1 GiB. Open saved files through Documents. Disconnect clears the browser's in-memory connection. To revoke a grant use the provider's account controls.
* Keep provider configuration out of source control. These grants do not enable uploads, background synchronisation, browser password access or mail access.

## Editor and JavaScript console

Widgets → Code & console opens an in-memory editor. Save before closing the browser. Open accepts UTF-8 files up to 2 MB. Page source → Edit a copy copies up to 500,000 characters of the live HTML. Editing that copy does not change the website.

Use an HTTP or HTTPS page for the console. Commands run with the current page's permissions. Only run code you trust. The console shows synchronous results and errors. Run editor as JS executes the entire buffer after confirmation. Command history resets when the target changes. Menu → Developer offers network and console recording.