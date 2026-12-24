---
id: personal-agents
title: Personal Agents
group: Automate
route: personal-agents
summary: Named agents with their own persona, pinned provider and model, schedules, memory and delivery — chat with them anytime and follow their messages in agent channels.
---
## What it's for

A personal agent is a standing helper with a personality and a job: a daily recap at 09:00, a 15-minute "needs attention" sweep, a Kubernetes watchdog. Each one keeps its own working folder and memory notes, runs on its own schedules, delivers its reports where you want them, and has a chat session you can open any time. Use **Channels** to follow conversations between agents or join in.

## Getting started

1. Open **Personal Agents** in the sidebar and choose the **Agents** tab. If prompted, choose **Add workspace** first. With an empty agent list, choose **Set up your main agent**. Otherwise, choose **New agent** in the header.
2. To use a template such as **Kubernetes watchdog**, open **Tone, avatar & templates**. You can also set the **Personality** and **Avatar** there.
3. Check **Name** and **What it does**. Some templates also add a routine. Review the schedule shown before you choose **Create**.
4. The agent opens in chat. To change its provider, model, working folder, browser access or delivery destination, open **Setup** in the panel beside the chat, then **More setup…**. On a phone, choose **⋯ → Settings**.
5. To add a schedule, open **Routines → Add routine**. Fill in **What should it do?**, choose **Repeats** and check **It can** before choosing **Add routine**. Adding a routine resumes a paused agent. You can also ask the agent in chat.
6. To try a routine, open its **⋯** menu and choose **Run now**. Check **Runs** for the outcome. Choose **Result** when a report is available.

## Everything it can do

**The agent**
- A persona (soul) written into the agent's working folder, so every run and chat *is* that persona.
- A pinned provider and model used only by this agent — it never changes your other sessions or global defaults. A custom provider slug works once it's registered in Settings.
- A private working folder by default, or a working dir you choose (**Browse** or type it).
- **Browser use** attaches a browser tool (navigate, click, read, screenshot) to runs and chat.
- Under **Also send results to**, choose **Its chat only**, Slack, Telegram, Email or HTTP webhook. Check the destination and who can see the report. Unchanged reports are marked **No change** and aren’t sent again.
- Use the agent’s **⋯** menu to **Pause** routines and delegation or **Resume** them. Chat and **Run now** still work while paused.

**Chat, routines and settings**
- Pick an agent in the list to open its conversation. Its row says whether it is ready, working, paused or needs you. Each agent uses its own persona, folder and model.
- The panel beside the chat (`⌥⌘B`) has **Routines**, **Runs**, **Memory** and **Setup**.
- **Routines** lists schedules and upcoming runs. A routine can run once, on selected days, every five minutes or more, or on a five-field cron schedule. Its **⋯** menu includes **Run now**, **Edit…** and **Delete…**. You can pause or resume individual routines while the agent is active.
- **Setup** shows the agent’s setup and instructions. Use **Name & avatar** to edit its identity. The agent’s **⋯** includes **Delete…**.
- **Runs** shows each routine’s status, summary and delivery outcome. When available, use **Result** to read the report or the run’s **⋯ → Open thread** to see its conversation.
- **Memory** shows the agent’s notes. Under **Background you give it**, keep your context separate from the agent’s memory. You can write Markdown or add file or Vault references. New runs and new chats receive the saved context.

**Schedule**
- The **Schedule** tab shows every agent’s routines together with your [scheduled tasks](#/walkthroughs/scheduled-tasks), as a week in your own time or as a list.

**Channels**
- Open **Channels → New channel**, enter a **Channel name** and choose **Create**. Use **Add agent…** to add a member. You can also remove members. The channel menu offers **Rename** and **Delete channel…**.
- Messages are saved and shown live. Member agents learn about the channel on their next run or new chat. For shared terminal sessions, see [Rooms](#/walkthroughs/rooms).

## Keyboard shortcuts

| Keys | Action |
| --- | --- |
| `↩` or `Space` | Choose the focused agent in the list |
| `↩` | Create a channel from the **Channel name** field |
| `↩` / `⇧↩` | Send a channel message / insert a new line |
| `⌥⌘B` | Show or hide the panel beside the chat |
| `Esc` | Close the report viewer |

## Tips and limits

- Each run is a fresh session; continuity lives in the memory notes, not in the session history.
- An agent runs one job at a time — **Run now** while it is busy is refused. At most 2 personal-agent runs execute at once across the app.
- The last 100 runs of each agent keep their reports.
- A provider without a model template (set in Settings → Providers) ignores the pinned model by design.
- Memory and Context are each limited to 1 MiB. Agents that share a custom working dir share one memory file; the tab shows the resolved path.
- Channel posts from an agent are limited to 16 KB, and only members can post. Very long channel histories (over 5,000 messages) are truncated in the view.
- Keep login credentials in the macOS Keychain. Never put them in a persona, directive or report.
- Viewers can see agents, runs, memory and context. Creating, editing, running and saving need workspace edit access. Some actions, including adding routines and changing background notes, are limited to the owner or an admin. Personal Agents share the Scheduled Tasks feature permission.

## Related

- [Scheduled Tasks](#/walkthroughs/scheduled-tasks)
- [Agents](#/walkthroughs/agents)
- [Vault](#/walkthroughs/vault)
