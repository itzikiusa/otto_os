---
id: factory
title: Factory
group: Build
route: factory
summary: Hand a change to agents and follow it from spec to a pull request, deciding at each gate.
---
## What it's for

Factory takes a piece of software work (a feature, a bug, a performance goal or a chore) and moves it through **Spec → Plan → Build → Verify → Review → Ship**. Agents do the work. You decide at the gates, and nothing leaves your Mac without your confirmation.

## Getting started

1. Open **Factory** and choose **New work item**.
2. Describe the change in your own words. Paste or drop images and PDFs if they help.
3. Pick the **Repository**: search every repository of this workspace, your other workspaces and this Mac, or choose **Browse…** for any folder.
4. Read **How it will run** beside the form: which model does what, how many agents work at once, the limits, and whether it starts now or waits.
5. Choose **Create and start**, or **Create without starting** to start it later.

## Everything it can do

- **Flows**: a flow is the recipe an item follows: its steps, models, limits, behavior, checks and instructions. The **Flows** tab lists the built-in ones and yours. Choose **+** for a new flow, or duplicate one from its **⋯** menu. Every setting says what it does and its default.
- **Customize…**: change any of those settings for one work item. Changed values are listed with **Reset**, and **Save as a new flow…** keeps them for next time.
- **Settings**: the **Settings** tab shows what is in force right now (items running, agents open, disk and memory), the flow each kind of work starts with, the default models, how many items run at once, and where to look for repositories.
- **Queue**: work items grouped by what they need: *Needs you*, *In progress*, *Waiting*, *Stopped or failed* and *Finished this week*. Each row says its state in a word, shows what is happening now, the six-step track, wall time and cost (≈ when it is an estimate). A waiting item shows its place and why it waits; **Start now** skips the wait. Filter by repository or to your own items, and search.
- **Board**: the same items in stage columns. Factory remembers which view you chose.
- **Work item page**: the lifecycle on the left, the selected stage in the middle, and the agents working now with the activity log on the right.
  - **Spec**: your request word for word, what "done" means with the checks that prove each point, and the questions asked, with who answered them.
  - **Plan**: the approach, the tasks with their files and owners, and the risks.
  - **Build**: the changed files with +/- counts and your own "viewed" ticks, and each file's diff. The page says honestly where the change is: on a branch, or in your checkout.
  - **Verify**: every check with its command, exit code and time, and who ran it: *Run by Otto* or *Run by the agent, observed by Otto*. When a check fails, the attempts show what each try changed.
  - **Review**: findings grouped by status, with the code at the line, the claim and who raised it. Select a file and line to open it on Build.
  - **Ship**: **Review pull request…** shows where the pull request goes, what is sent (you can edit the title and description), which files are held back, and who will see it, before anything is opened. Otto does not merge.
  - **Result**: what was done, the criteria and checks that back it, known issues and how to try it. A failed or stopped item leads with what went wrong and lets you start it again.
  - **Setup**: the flow, models and limits of this item. You can change them until it starts.
  - **Run details**: the whole run: checklist, tasks, steps, questions, findings and summary.
- **Earlier flow runs**: runs that were not started from a work item, under the queue.
- **Gates**: when an item needs you, the full question appears on its stage, with each choice's cost spelled out under the buttons. Other stages show a one-line reminder that takes you there.
- **Tell the lead…**: steer the lead agent at any time; tick **Rethink the plan** to have it plan again.
- **⋯** on a work item: Pause or Resume, Stop, Rename, Copy link, and Delete once it has finished (the branch, pull request and threads are kept).

## Keyboard shortcuts

⌘K → **New work item…**, **Show the queue**, **Show the board**. In a picker, type to search, then ↑ ↓ and Return. On the work item page, ↑ and ↓ move along the lifecycle.

## Tips and limits

- Cost is an estimate from token counts unless it says otherwise. With no known price, Factory shows tokens only.
- Opening a pull request always asks first, even with **Hands-off until a PR is ready**.
- Deploy is not offered yet.

## Related

- [Workflows](#/walkthroughs/workflows)
- [Threads](#/walkthroughs/threads)
