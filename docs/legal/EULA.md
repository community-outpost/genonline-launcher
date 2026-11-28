# Generals Online License Agreement

> **DRAFT, not legal advice.** Fill in the items in `[brackets]`, and have the text reviewed before
> it is published. The "Notes for review" at the end are not part of the agreement.

**Version:** 1.0 · **Last updated:** 22 November 2026

Generals Online is free, open-source software made by volunteers: the Generals Online project
("we", "us"). This agreement explains what you get when you install it, the parts that are not
open source, and what Setup does to your computer. It is short on purpose. Playing online is
covered by our Code of Conduct, and data by our Privacy Policy.

By ticking the box on this page, you agree to this agreement. Setup does not go on without it.

## 1. It is open source

1.1. The Generals Online launcher and game client are licensed under the **GNU General Public
License, version 3** (GPL). The game client is built on the source code Electronic Arts released
under that license. You may use, study, share and change them under the GPL's terms.

1.2. The source code is available at:

- launcher: https://github.com/community-outpost/GenOnlineLauncher
- game client: https://github.com/community-outpost/genonline-client

1.3. **Nothing in this agreement limits the rights the GPL gives you.** If this agreement and the
GPL ever differ for GPL-covered code, the GPL wins.

1.4. Generals Online is not made, endorsed or supported by Electronic Arts. *Command & Conquer*,
*Generals* and *Zero Hour* are trademarks of Electronic Arts Inc. You need your own copy of the
game, which comes with its own license.

## 2. The parts that are not open source

2.1. Generals Online can use software from Epic Games, Inc. and its affiliates ("Epic"): the Epic
Online Services SDK, which Generals Online needs for **Easy Anti-Cheat** and for **EOS P2P**
(one of the ways it connects you to other players, described in the Privacy Policy), and Easy
Anti-Cheat itself if you choose it. EOS P2P is on by default and can be turned off unless you use
Easy Anti-Cheat; with both off, Epic's software is not installed. Epic's software is not covered
by the GPL. It is Epic's, and you may use it only as part of Generals Online. Its licenses and
notices come with Generals Online and are shown in the launcher under
**Options › About › Licenses**; do not remove them.

2.2. **Epic Online Services and Easy Anti-Cheat are provided "as is". Epic, its licensors and its
and their affiliates make no representations or warranties and give no conditions of any kind,
express or implied, about the Epic software and services included in or used by Generals Online
("Epic Materials"), and have no liability to you of any kind arising from or related to the Epic
Materials. We make no representations or warranties, give no conditions and accept no liability on
Epic's behalf about the Epic Materials.**

## 3. What Setup does to your computer

3.1. Setup lists every step before you click **Install** or **Upgrade**. Depending on your choices
it may:

- install the launcher in your user folder (`%LOCALAPPDATA%\GeneralsOnline`) and add it to
  **Apps & features**, where you can uninstall it;
- create desktop and Start menu shortcuts;
- download the Generals Online game files;
- after one administrator prompt: install runtime components the game needs, let standard users
  write to the game folders you chose so the game runs without administrator rights, and install
  Easy Anti-Cheat if you chose it;
- install the Epic Online Services SDK if EOS P2P is on or you chose Easy Anti-Cheat;
- move modified game settings files (INI files) that would block online play aside, so they can be
  put back;
- when you upgrade from an older Generals Online launcher, replace it and keep its shortcuts and
  settings.

3.2. The launcher keeps itself and the game files up to date, and online play may need the latest
version.

3.3. Unless you turn it off in Setup or **Options**, the launcher and the game send a crash report
when they crash. Your account name is not attached. Section 5 of the Privacy Policy lists what a
report holds.

3.4. You can remove Generals Online at any time in **Apps & features › Generals Online ›
Uninstall**. Anti-cheat can be switched or removed in **Options**.

## 4. No warranty

4.1. Generals Online is made by volunteers and comes **without any warranty**, as the GPL says
(sections 15 and 16). To the fullest extent the law allows, we are not liable for damages arising
from using it or not being able to use it.

4.2. Nothing here limits liability that the law does not allow to be limited, such as for death or
personal injury caused by negligence, for fraud or intent, or your rights as a consumer.

## 5. General

5.1. We may update this agreement and will show the new version in the launcher before it applies.

5.2. Dutch law applies. If you are a consumer, you keep the protection of the mandatory laws of the
country where you live and may also go to its courts.

5.3. Questions: support@generals.online

---

## Notes for review (not part of the agreement)

1. **Why this is not a classic EULA.** The launcher and client are GPL-3.0, so we cannot grant a
   narrower "personal, non-transferable, revocable" license or forbid resale (GPL-3.0 §10: no further
   restrictions). This text only adds what the GPL allows: notices, Epic's disclaimer and extra
   warranty disclaimers (GPL-3.0 §7(a)). Rules for online play (cheating, conduct, bans, anti-cheat
   tampering) live in the Terms of Service, because they govern use of our servers, not the code.
2. **When Epic's code is installed.** The EOS SDK is needed for Easy Anti-Cheat and for EOS P2P,
   Epic's relay (user, 2026-11-14). EOS P2P is its own player option (client session,
   2026-11-14): on by default, always on with Easy Anti-Cheat, optional with Generals Online
   Anti-Cheat. So most players get Epic's code; only a player with EOS P2P off and Generals Online
   Anti-Cheat does not. Direct connections use Valve's GameNetworkingSockets and the other relay is
   Cloudflare TURN; neither needs Epic code. Section 2 has to be in the agreement everyone accepts,
   because Epic's parts can come into use without Setup running again (turning EOS P2P on in
   Options). The launcher has the EOS P2P switch in Setup and Options; the game client does not
   act on it yet (client task P9).
3. **Still an EULA for Epic.** EOS Developer Agreement (15 Feb 2024) §3.1(c) requires an end user
   license agreement that "explicitly disclaims any representations, warranties, conditions, and
   liabilities related to the Epic Materials". Section 2.2 is that clause; keep its meaning. The
   Epic parts are the only thing this agreement licenses (2.1).
4. **Third-party notices.** EOS Developer Agreement §6.3.1 and §6.5: ship the SDK's
   `ThirdPartyNotices/ThirdPartySoftwareNotice.txt` (EOS SDK 1.18.1.2) unchanged with the client and
   show it under Options › About › Licenses: the launcher embeds the file byte for byte
   (`resources/licenses/`), with the GPL, GameNetworkingSockets, Noto Sans, Lucide and the Rust
   package notices (`examples/third_party_notices.rs`). The client must still ship the file
   unchanged next to its own copy of the SDK.
5. **Source links (1.2).** Confirm the launcher repository is public, and add the client's.
6. **GPL and Epic together.** Whether the proprietary EOS SDK and Easy Anti-Cheat may ship with the
   GPL client (system library exception, separate programs) is a question for the client project.
7. **Section 3** matches Setup on `feat/installer-v2`; update it when Setup changes. 3.3 covers the
   launcher's own crash reports (`src/crash_report.rs`) and the game's.
8. **No legal entity.** See Privacy note 7. A foundation (*stichting*) would limit the organisers'
   personal liability.
9. **Dutch law.** This is *algemene voorwaarden* (BW 6:231 ff.): the link next to Install/Upgrade
   offers it in time (6:233–234). Keep 4.2 (6:237). Consumers keep their own law and courts (Rome I
   art. 6, Brussels I bis art. 18).
10. **Acceptance line in Setup:** "By installing you agree to the Generals Online License Agreement,
   Terms of Service and Privacy Policy", each a link.
