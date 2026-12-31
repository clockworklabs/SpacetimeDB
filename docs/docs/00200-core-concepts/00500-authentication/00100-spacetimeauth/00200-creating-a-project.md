---
title: Creating a project
---

:::warning

SpacetimeAuth is currently in beta, some features may not be available yet or may change in the future. You might encounter bugs or issues while using the service. Please report any problems you encounter to help us improve SpacetimeAuth.

:::

SpacetimeAuth is a service that can be enabled for any module published on
Maincloud. Check out our [Deploy to Maincloud](../../../00250-how-to/00100-deploy/00100-maincloud.md)
guide to learn how to publish a module.

## 1. Enabling SpacetimeAuth for a module

Deploy your module to Maincloud if you haven't already, then enable SpacetimeAuth
from the CLI or the dashboard. You must be the owner, an admin or a developer of
the database.

### From the CLI

Pass the name of your database, not its identity:

```bash
spacetime login
spacetime auth enable my-database
```

If SpacetimeAuth is already enabled, this changes nothing.

Then set the redirect URI of the default client. The output includes the client ID
(`id`) to use in your app:

```bash
spacetime auth client set my-database redirect_uris https://myapp.com/callback
```

See the [`spacetime auth` reference](../../../00300-resources/00100-cli-reference/00100-cli-reference.md#spacetime-auth)
for the other settings.

### From the dashboard

1. Navigate to the dashboard of your deployed module on Maincloud:
   1. Click on your profile picture in the top right corner.
   2. Select "My profile" from the dropdown menu.
   3. Click on the desired module from the list of your deployed modules.
      ![Module dashboard](/images/spacetimeauth/module-dashboard.png)
2. In the left sidebar, click on "SpacetimeAuth".

   ![Module sidebar](/images/spacetimeauth/module-sidebar.png)

3. Click on the "Use SpacetimeAuth" button.
   ![Enable SpacetimeAuth](/images/spacetimeauth/use-spacetimeauth.png)

## 2. Exploring the Dashboard

The dashboard provides you with multiple tabs to manage different aspects of
your project:

- **Overview**: A summary of your project, including a table of recent users.
- **Clients**: A list of all clients (applications) that can be used to
  authenticate in your applications.
  A default client is created for you when you create a new project.
- **Users**: A list of all users in your project, with options to search, filter,
  and manage users.
- **Identity Providers**: A list of all identity providers (e.g. Google, GitHub,
  etc.) that can be used to authenticate users in your project.
- **Customization**: Live editor to customize colors, logos, and authentication methods.

![Project overview](/images/spacetimeauth/project-overview.png)

## 4. Next Steps

Now that you have created a SpacetimeAuth project, you can start configuring it
to suit your application's needs. Check out our [configuration guide](./00300-configuring-a-project.md)
for more information on setting up identity providers, customizing templates,
and managing users and roles.
