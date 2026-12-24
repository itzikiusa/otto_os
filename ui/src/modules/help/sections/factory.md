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
3. Pick the **Repository** to start from; the plan adds others when the work needs them. Search every repository of this workspace, your other workspaces and this Mac, or choose **Browse…** for any folder. When nothing matches, it says where it looked; **Add a folder to search…** looks in one more.
4. Read **How it will run** beside the form: which model does what, how many agents work at once, the limits, and whether it starts now or waits.
5. Choose **Create and start**, or **Create without starting** to start it later.

## Everything it can do

- **Flows**: a flow is the recipe an item follows: its steps, models, limits, behavior, checks and instructions. The **Flows** tab lists the built-in ones and yours. Choose **+** for a new flow, or duplicate one from its **⋯** menu. Every setting says what it does and its default.
- **Customize…**: change any of those settings for one work item. Changed values are listed with **Reset**, and **Save as a new flow…** keeps them for next time.
- **Settings**: the **Settings** tab shows what is in force right now (items running, agents open, disk and memory), the flow each kind of work starts with, the default models, how many items run at once, and where to look for repositories.
- **Queue**: work items grouped by what they need: *Needs you*, *In progress*, *Waiting*, *On hold*, *Stopped or failed* and *Finished this week*. Each row says its state in a word, shows what is happening now, the six-step track, the time agents worked (hover for the whole time, waiting included) and cost (≈ when it is an estimate).
- **Manage the queue**: a waiting item shows its place and why it waits. **Start now** skips the wait, and says so when it goes over the limit; **Run next** moves the item to the front; **Hold** (in **⋯**) takes it out of the queue until you choose **Put in the queue** or **Start now**. **Continue** on a failed item runs the failed step again and keeps the finished work; **Resume** on a paused one goes on from its step; **Start over** on a stopped or failed one runs the same request again from the beginning, on a new branch.
- **Filter**: by repository, to your own items, or by words in any order. The words also search **Earlier flow runs**.
- **Board**: the same items in stage columns. Factory remembers which view you chose.
- **Work item page**: the lifecycle on the left, the selected stage in the middle, and the agents working now with the activity log on the right.
  - **Spec**: your request word for word, what "done" means with the checks that prove each point, and the questions asked, with who answered them.
  - **Plan**: the approach, the repositories and why each was added, what each task does, with its files, its owner and what has to pass, what changed in the plan since, and the risks.
  - **Build**: the changed files with +/- counts and your own "viewed" ticks, and each file's diff. The page says honestly where the change is: on a branch, or in your checkout.
  - **Verify**: every check with its command, exit code and time, and who ran it: *Run by Otto*, *Run by the agent, observed by Otto*, or *Judged by an agent* when there is no command to run. When a check fails, the attempts show what each try changed, and the stage says which attempt runs now and why.
  - **Review**: findings grouped by status, with the code at the line, the claim and who raised it. Below them, who read the change in each round and the score each gave. Select a file and line to open it on Build.
  - **Ship**: **Open pull request…** shows where the pull request goes, what is sent (you can edit the title and description), which files are held back, and who will see it, before anything is opened. When none can be opened, it says why. An item finished without a pull request says where the work is, with the commands that bring it into your checkout. Otto does not merge. A run that changed several repositories opens one pull request for each.
  - **Result**: what was done, the criteria and checks that back it, known issues and how to try it. A failed item leads with what went wrong and **Continue**. A stopped item says who stopped it; it cannot continue, only be started over as a new item.
  - **Setup**: the flow, models and limits of this item. You can change them until it starts.
  - **Run details**: the whole run: checklist, tasks, steps, questions, findings and summary.
- **Earlier flow runs**: runs that were not started from a work item, under the queue.
- **Gates**: when an item needs you, the full question appears on its stage, with each choice's cost spelled out under the buttons. Other stages show a one-line reminder that takes you there.
- **Running now**: commands and agents that take long, with how long they should take. Nothing is stopped by a clock: choose **Decide** to keep waiting, look closer, stop it and try again, or go on without it.
- **Add a repository…** (in **⋯**): one more repository for an item that is still open, with what has to change there.
- **Accounts**: a role can run on one of your own accounts of its agent. Pick it beside the model in **Customize…**.
- **Tell the lead…**: steer the lead agent at any time; tick **Rethink the plan** to have it plan again.
- **⋯** on a work item: Pause or Resume, Stop, Rename, Copy link, and Delete once it has finished (the branch, pull request and threads are kept).

## Keyboard shortcuts

⌘K → **New work item…**, **Show the queue**, **Show the board**. In a picker, type to search, then ↑ ↓ and Return. In the queue, ↑ and ↓ move between items and Return opens one. On the work item page, they move along the lifecycle.

## Tips and limits

- Cost is an estimate from token counts unless it says otherwise. With no known price, Factory shows tokens only.
- Opening a pull request always asks first, even with **Hands-off until a PR is ready**.
- With read-only access (the Viewer role in the workspace, or view-only Agents) you can follow everything; the controls are left out and the page says why.
- Deploy is not offered yet.

## Related

- [Workflows](#/walkthroughs/workflows)
- [Threads](#/walkthroughs/threads)
