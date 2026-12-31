# Getting Minecraft sign-in approved

Strata's own app is registered and its ID is in the launcher. Mojang still has to approve it. These are the steps, also for forks, which need an ID of their own. A build without an ID only runs Minecraft's official demo. Only the account that will own the app can do it. Mojang reviews requests by hand, so it can take days or weeks.

1. Open https://portal.azure.com, sign in with your Microsoft account and go to **App registrations**, then **New registration**. If it says you have no directory, it asks you to set up a free Azure account first.
2. Name: `Strata`. Supported accounts: **Personal Microsoft accounts only**.
3. Redirect address: choose **Mobile and desktop applications** and enter `http://localhost`. Then **Register**.
4. Don't create a client secret. A launcher can't keep one.
5. Copy the **Application (client) ID** and the **Directory (tenant) ID** from the Overview page. They aren't secret.
6. Open https://aka.ms/mce-reviewappid and send the form with those IDs. Say it is an open source launcher that signs players in to their own accounts.
7. Put the client ID in `CLIENT_ID` in `launcher/src/auth.rs` and build. The Sign in button appears by itself. Before Mojang's approval, Microsoft and Xbox accept the sign-in but Minecraft refuses it, and Strata says so.

A public repository or website makes the request easier to judge, so decide on those first.
