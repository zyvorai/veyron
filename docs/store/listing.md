<!-- Copyright 2026 Zyvor AI Labs · https://zyvor.dev -->
# Veyron: Mac App Store listing

## Status

Submitted to App Review on 2026-12-31 as **Zyvor Veyron** (version 1.0, build 1); waiting for review.

- Price: Free
- Territories: all except mainland China
- Release: automatic on approval
- App privacy: Data Not Collected (published)
- Support URL: https://zyvorai.github.io/veyron/
- Privacy policy URL: https://zyvorai.github.io/veyron/privacy-mac.html

## Name (30 max)
Zyvor Veyron

## Subtitle (30 max)
Your virtual machines, on Mac

## Category
Developer Tools

## Promotional text (170 max)
See your virtual machines, check their status, start and stop them, and open the full web console, all from a Mac window. Try the built-in demo without a server.

## Keywords (100 max)
virtual machine,vm,kubernetes,server,console,vnc,devops,infrastructure,cluster,sysadmin,admin

## Description
Veyron for Mac connects to a Veyron server that you or your organisation runs, and puts your virtual machines in a native window.

MACHINES
• A list of your machines with their status at a glance, and a filter by name, status or address
• Details for each machine: vCPUs, memory, disk, operating system, node, IP address and conditions
• Start and stop machines, with a confirmation before stopping

CONSOLE
• The server's full web console in the same window, including screen and serial consoles
• Upload images with the Mac file picker and save downloads where you choose

MAC FEATURES
• Menu bar item that shows whether your server answers
• Keyboard shortcuts for switching pages, reloading and zooming
• Self-signed certificates are shown to you by fingerprint before they are trusted, and you are warned if one changes

TRY IT FIRST
Choose "Explore demo" on the first screen to look around with invented sample machines. The demo contacts no server.

A Veyron server is needed to manage real machines. What you can do depends on the role of your account on that server.

## Screenshots
2880 × 1800, in `screenshots/`. All show the app's own screens; the machine pages show the demo's sample data.
1. `1-connect.png`: connect to your server, or explore the demo
2. `2-machines.png`: machines and their details
3. `3-problem.png`: see what is wrong with a machine
4. `4-stopped.png`: start and stop (demo)

## App Review notes
Veyron is a client for a server that our users run on their own infrastructure, so there is no public server or account to sign in to.

To review the app without a server, click **Explore demo** on the first screen. It opens the native Machines pages with invented sample data: select machines, filter the list, read their details, and press Start or Stop. The demo makes no network connection and its actions change only the sample on screen. A "DEMO" bar is shown throughout; **Exit Demo** returns to the first screen.

With a server, the same pages show real machines (read from the server's API, using the sign-in made on the Console page), and the Console page shows the server's web console.

Network use: the app connects to the server address the user types, which may be on the local network. HTTPS is required except for localhost. Because a self-hosted server often has a self-signed certificate, the app shows its fingerprint and asks before trusting it.

Contact: sales@zyvor.dev
