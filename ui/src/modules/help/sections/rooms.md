---
id: rooms
title: Rooms
group: Work
route: rooms
summary: Use your other Mac from here, its screens, apps, mouse and keyboard. Or meet people with voice, shared screens and a live session, then review a recap.
---

## Use your other Mac

Rooms shows your other Macs under **My computers**. Open one and use it as if you sat there: every screen is a tab, and so is any single app you add with **+**.

**Set it up, once**

1. On the other Mac, open **Rooms** in Otto and turn on **Let my other Macs control this one**. Otto lists what macOS still has to allow, each with a button: showing the screen, and using the mouse and keyboard. **Talk to Macs on the same network** is only needed without Tailscale. Staying awake is optional.
2. On this Mac, choose **Add a Mac…** and pick it. Both Macs show six digits. Compare them, choose **The codes match** here and, on the other Mac, tick **Control this Mac** and approve.
3. Choose **Open**.

Away from home, both Macs need Tailscale. A Mac you added at home then opens from afar too: Otto remembers its addresses. If yours is not found, enter its Tailscale address under **Not in the list?**. For a computer you added already, **⋯ → Change address…** sets a new address.

**While it is open**

- Click a tab for another screen or app, or press `⌃⌥←` / `⌃⌥→`, or `⌃⌥1` to `⌃⌥9`. Otto opens it next time on what you used last.
- `⌃⌥Esc` gives the keyboard back to Otto. Click the picture to use the other Mac again. `⌃⌥F` switches full screen.
- **Send…** has the shortcuts macOS keeps for the Mac you sit at: Lock Screen, Spotlight, Switch App, Mission Control and Force Quit. **⋯ → Send all shortcuts** sends them as you press them. For that, macOS on this Mac has to allow Otto too; if it does not, Otto says so and offers **Allow…**.
- **⋯** also has **Sharpness**, **Actual size**, **View only**, **Copy here, paste there** and **Details** with the measured speed and delay. Copied passwords stay where they are, when the password app marks them.
- A locked Mac shows its lock screen. Type its password in the picture. A Mac that shows only chosen apps has to be unlocked there.
- One window at a time shows a Mac. **⋯ → Open in this window** moves it, and a window that lost it has **Show it here**.
- If the connection drops, the last picture stays, dimmed, and Otto connects again by itself.

**On the Mac that is controlled**

- Otto shows who is connected, with **Stop**. After Stop nobody gets back in until someone chooses **Allow again** there.
- Whoever uses its own mouse or keyboard goes first: what you type waits a moment.
- **More options → Only these apps** limits other Macs to the apps you tick. Find them by name, then **Save**. The same place can lock the Mac again afterwards.

Both Macs need macOS 14 or later and the Otto app. The controlled one also needs a built-in video encoder. A phone or a browser shows the list and can't open a Mac.

## Start a room with people

1. In **Rooms**, choose **Start a room**. To share a session right away, open a running local agent or shell session and choose **Start room…** from its More menu.
2. Check your display name and choose **Start room**. The room opens in its own window, and an invitation is already copied. Otto says who can open it: only this Mac, your network, your Tailscale network or anyone with the link. If it asks **Who is it for?**, choose **People on this network** or **People in my Tailscale**: the link changes, is copied again, and Otto remembers your choice for the next room.
3. Send the invitation. One person can use it, within ten minutes, and can only look. For more people, or for someone who may type in the session, choose **Invite someone…** in the room. **Maximum access** has **View only** and **May be granted control**.
4. Your teammate opens **Rooms → Join room…**, pastes the invitation and requests entry. Nobody comes in until you admit them.

Closed the room's window? **Open room** on the Rooms page brings it back.

A room holds the host and up to three guests. Without a session you talk, chat and share screens. With one, everyone also sees that session and its available terminal history. Ending the room disconnects everyone, and the session keeps running.

## Talk, present and point things out

Room chat is separate from the agent conversation. Choose **Join audio**, then turn on your microphone to speak.

Use **Share screen…** to choose a source from the platform's capture picker. Available screens, windows and tabs depend on the browser and operating system. A guest first chooses **Request to present**, and the host allows it. Several people can share at once, one source each.

Every shared screen is a tab, next to **Session** when the room has one. A new screen opens by itself while you only watch the session. It never covers a terminal you type in or a screen you chose: its tab gets a dot instead. While a screen is open and another is shared, **Side by side** shows two at once: the ones you looked at last, or a new one in a free place. What you open changes nothing for the others.

Request annotation permission to point, highlight or draw over another person's shared screen. The presenter approves access. Marks appear in Otto over that source; they do not edit the presented application.

## Give and take back control

A guest with editor access can **Request control**. The host chooses **Give control…** to let that person type into the shared terminal. Only one person controls it at a time. The host can **Take back control** whenever needed.

Terminal control allows commands with that session's permissions. It does not grant mouse or keyboard control of the host's computer: only your own Macs, under **My computers**, can do that.

## Capture a transcript and summary

1. Choose **Prepare a full recap…**. For speech, configure an installed local whisper.cpp executable and a multilingual model in recap settings.
2. Ask everyone to consent. After everyone agrees, select **Start capture**. The banner shows when capture is active; a new participant, disconnection or withdrawn consent pauses it.
3. Choose **Finish recap** and allow pending recognition to finish. Open the recap to review **Transcript** and **Activity & screens**: speech, chat, terminal output, presentation activity, annotations and saved screen samples.
4. In **Summary**, choose **Generate summary…**. After confirmation, Codex uses your existing ChatGPT subscription sign-in to produce a draft with an overview, decisions, actions and open questions. No API key is needed. Review the draft before using it.

The full accepted archive stays on the host and can be exported. Screen images are periodic samples, not a continuous recording. Missing or failed recognition appears as a coverage gap. Summary generation sends captured text and selected shared images to Codex and uses your subscription allowance.

## Connecting other computers

This part is about rooms with people. Starting a room does not open your Mac to other computers. If Otto says **Only this Mac can open this link**, the administrator of this Otto can turn on **Settings → Daemon → Network listener**. Invitations then work for people on your local network or, if you choose that, for people in your Tailscale network. Otto restarts for this and an open room ends, so start it again afterwards.

For the administrator, **Rooms → Connection settings… → Check connection** says who can open your invitations and whether voice and screens will work, with the one thing to change if they won't. It checks from this Mac, so a guest's own network can still block them. Then add a relay server under **Advanced**. Chat and the session work even when voice and screens can't connect.

## Related

- [Agents](#/walkthroughs/agents)
- [Phone and remote access](#/walkthroughs/phone-and-remote)
