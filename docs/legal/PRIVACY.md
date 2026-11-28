# Generals Online Privacy Policy

> **DRAFT, not legal advice.** Fill in the items in `[brackets]`, and have the text reviewed before
> it is published. The "Notes for review" at the end are not part of the policy.

**Version:** [1.0] · **Last updated:** [date]

This policy explains what data Generals Online (the launcher, the game client and the online
services) collects, why, who sees it and what your rights are. We collect only what we need to run
Generals Online, and we never sell data.

## 1. Who we are

Generals Online is run by the Generals Online project, a volunteer community team ("we", "us"). We
are the controller of the data described here. Contact: support@generals.online.

## 2. What we collect and why

| Data | When | Why | Legal basis (GDPR art. 6) |
|---|---|---|---|
| **Account data:** user ID, session ID, sign-in type (Steam, Discord or GameReplays) and that service's numeric ID, display name | When you sign in | To run your account | Contract |
| **IP address** | When you register or sign in | Network connectivity and enforcing bans | Contract; legitimate interest (fair play) |
| **Game stats:** wins, losses, favourite army and similar | When you play online | Stats and leaderboards | Contract |
| **Connection outcomes:** whether connecting to players in a lobby worked | When you join a lobby | Improving connectivity | Legitimate interest |
| **Connection data:** your public IP address and port, and your game traffic (section 3) | When you play an online match | Connecting you to the other players | Contract |
| **Anti-cheat data** (section 4) | While you play online | Detecting cheating and enforcing bans | Legitimate interest (fair play) |
| **Crash reports** (section 5) | When the launcher or game crashes, unless you turned it off | Fixing bugs | Legitimate interest; you can object at any time by turning it off |

Lobby lists and other match data that only exists while you play are not stored.

## 3. How you connect to other players

Matches are peer-to-peer: your game talks to the other players' games. Generals Online tries these
in order and uses the first that works:

1. **Direct connection.** Your game connects straight to each player, using Valve's open-source
   GameNetworkingSockets library. To find the address other players can reach you on, it asks a
   STUN server (ours at stun.playgenerals.online, or Cloudflare's at stun.cloudflare.com).
   **The other players in your match see your public IP address**, and you see theirs.
2. **EOS P2P, if it is turned on.** If a direct connection is not possible, your traffic goes
   through Epic's EOS P2P relay servers. Other players then see Epic's address, not yours; Epic
   sees your IP address and passes on your game traffic. EOS P2P is on by default. You can turn it
   off in Setup or in the launcher's **Options**, except while you use Easy Anti-Cheat, which
   always needs it.
3. **Relay through our TURN server.** If EOS P2P is off or does not work, your
   traffic goes through our relay at turn.playgenerals.online, run on Cloudflare's network. Other
   players see the relay's address, not yours; Cloudflare sees your IP address and passes on your
   game traffic.

The relays pass game traffic on; they do not store it. [Confirm: what Cloudflare and Epic log, and
for how long.] We record only whether each connection worked (connection outcomes, section 2).

## 4. Anti-cheat

You choose one anti-cheat in Setup or in the launcher's Options.

- **Easy Anti-Cheat** (by Epic Games, Inc.) installs a Windows service that runs while you play
  online. To detect cheating it collects information about your computer (such as hardware and
  operating system identifiers), the programs and drivers running on it, and your game session, and
  sends it to Epic, which shares the results with us. Epic's own privacy notice applies to Epic's
  processing: [link to Epic's Easy Anti-Cheat privacy notice].
- **Generals Online Anti-Cheat** collects [describe: what it checks, what it sends, to which
  server] and sends it to us.

We use anti-cheat results only for fair play: detecting cheating and enforcing bans.

## 5. Crash reports

When the launcher or the game crashes, it sends a crash report to our own error tracker (GlitchTip)
on our servers. Your account name is not attached. Only Generals Online staff can see crash reports.

- A **launcher** report holds the error message, where in the launcher's code it happened (file,
  line and the chain of calls), the launcher version and the environment ("live"). Your Windows
  user name and folder names are removed from it. It holds no computer name, no memory dump and no
  files. The launcher log notes the ID of each report it sends, so when you share your log with us
  we can find the report.
- A **game** report holds where the crash happened, the program's state at that moment (a memory
  dump of the program), its version and your Windows version.

The **Send crash reports** switch in Setup and in **Options** turns this off for both the launcher
and the game.

## 6. Data that stays on your computer

The launcher keeps its settings, logs and downloads in `%LOCALAPPDATA%\GeneralsOnline` on your
computer. We do not receive them.

- **Diagnostics** in Options builds a report about your setup. It is only copied to your clipboard;
  we receive it only if you send it to us, for example in a support request. User names in its
  folder paths are scrambled.
- The diagnostics **speed test** sends test data to Cloudflare's speed-test service
  (speed.cloudflare.com), which sees your IP address.

## 7. Data the launcher's normal use reveals

To check for updates, download game files and show how many players are online, the launcher
connects to our servers (playgenerals.online and its download mirrors) and to GitHub for some
downloads. Like any web request, these reveal your IP address to the server; we use it only to
deliver the files and to protect the servers.

## 8. Who else sees data

We share data only with these providers, and only as needed for what they do for us:

| Provider | What for | Where |
|---|---|---|
| Cloudflare | Hosting, network protection, STUN and TURN relay, speed test | Worldwide; EU when accessed from the EU |
| OVH Cloud | Servers | EU |
| Our own servers (Netherlands and France) | Crash reports (GlitchTip) | EU |
| Epic Games | EOS P2P relay (section 3, unless you turn it off); Easy Anti-Cheat (if you choose it) | US and worldwide |
| GitHub | Some downloads | US |

When data goes outside the European Economic Area, we rely on the EU–US Data Privacy Framework or
the European Commission's standard contractual clauses.

We may also disclose data when the law requires it.

## 9. How long we keep it

| Data | Kept for |
|---|---|
| Account data and stats | Until you ask us to delete your account |
| IP addresses (sign-in and connection records) | 90 days; device records 90 days after last seen, longer while a ban on the account lasts |
| Anti-cheat results | [period]; longer for banned accounts while the ban lasts |
| Connection outcomes | 30 days |
| Crash reports | [90 days] |

## 10. Your rights

You can ask us to:

- give you a copy of your data;
- correct it;
- delete it, including your account;
- restrict or object to its use, including crash reports and connection outcomes;
- give it to you in a portable format.

Send your request to support@generals.online. We answer within one month. If a ban is in place, we
may keep the data needed to enforce it.

You can also complain to a data protection authority. In the Netherlands, that is the Autoriteit
Persoonsgegevens (autoriteitpersoonsgegevens.nl), or you can go to the authority in the country
where you live.

## 11. Children

Generals Online is not meant for children under 16 without a parent's or guardian's permission. If
you believe a child has given us data without permission, contact us and we will delete it.

## 12. Changes

We will show changes to this policy in the launcher or on our website before they apply.

---

## Notes for review (not part of the policy)

1. **Replaces** the current page at https://www.playgenerals.online/privacypolicy. Everything that
   page lists is kept (account data, IP, stats, crash dumps, connection outcomes, Cloudflare, OVH,
   Sentry). Added: how players connect (section 3), anti-cheat (section 4), the launcher (sections 6 and 7), Epic and GitHub as
   recipients, legal bases, retention, rights and the complaint route.
2. **Contact.** The current page uses privacy@playgenerals.online; this draft uses
   support@generals.online to match the License Agreement and Terms. Keep the old mailbox monitored or forward
   it.
3. **Generals Online Anti-Cheat (section 4)** must be described by whoever built it: what it
   inspects, what leaves the computer, where it goes and how long results are kept.
4. **Easy Anti-Cheat roles.** Confirm with Epic's EOS/EAC terms whether Epic acts as our processor
   or as a separate controller for anti-cheat data, and link Epic's notice. The wording in section 4
   assumes Epic is at least partly its own controller.
5. **Crash report contents (section 5)** describe the game client's Sentry dumps and the launcher's
   reports (`src/crash_report.rs`, GlitchTip project 2, environment `live`). Sentry is not used:
   crash reports go to our own GlitchTip. Check its retention, that IP storage is off in both
   projects, and that the dump settings match what is written (a full memory dump can contain more
   than "state").
6. **Retention periods (section 9)** are blanks to fill with what the servers actually do.
7. **Controller without an entity.** GDPR still applies to the volunteers who decide on the
   processing. Naming a person or foundation as controller, and a postal contact, makes the policy
   complete (GDPR art. 13(1)(a)).
8. **Age 16:** see Terms note 2.
9. **Connections (section 3).** Order confirmed by the user on 2026-11-14: direct (GNS), then
   EOS P2P, then Cloudflare TURN; without EOS P2P, direct then Cloudflare TURN. EOS P2P is its own
   player option (client session, 2026-11-14): on by default, always on with Easy Anti-Cheat, and
   optional with Generals Online Anti-Cheat. The launcher has the switch in Setup and Options
   (`client.json` `plugins.transport`); the game client does not act on it yet (client task P9),
   so section 3 item 2 describes it as planned until that ships. Still to confirm with the client project: whether direct or TURN can
   be turned off, and what Cloudflare and Epic log. The launcher's NAT test uses the same
   STUN servers (`src/diagnostics/stun.rs`) and `turn.playgenerals.online` (`net.rs`).
10. **GameNetworkingSockets** is Valve's BSD-3-Clause library; its copyright notice must ship with
    the client; the launcher shows it under Options › About › Licenses.

<!-- Facts checked against the services repository (22 November 2026). Still open: how long
anti-cheat results are kept (no period is set), the Easy Anti-Cheat privacy notice link, what
Generals Online Anti-Cheat collects, and whether GlitchTip really deletes after 90 days (an
infrastructure setting). The services publish their own Privacy Policy, Terms of Service and Rules
of Engagement at /legal/privacy, /legal/terms and /legal/rules: keep these drafts consistent with
them, or link to them instead of duplicating. -->
