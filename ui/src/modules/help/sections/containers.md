---
id: containers
title: Containers
group: Infrastructure
route: containers
summary: Inspect local Docker containers, images, volumes and networks.
---
## What it's for

Check which containers are running on this computer and read their logs.
For pods in a cluster, open [Kubernetes](#/walkthroughs/kubernetes).

## Getting started

1. In the sidebar, open **Containers** under **Infrastructure**. Look under **More** there if needed. Check the active context under the title. A context selects the container engine Otto reads and controls.
2. Choose **Containers**. Filter by name, image or port. Select **Running** or **Stopped** to narrow the list.
3. Pick a container. **Overview** shows its configuration. **Logs** shows its output. **Stats** shows resource use. On a phone, go back to **Containers** to return to the list.

## Find other resources

- Open **Images**, **Volumes** or **Networks** to inspect resources in the same context.
- If a container seems missing, clear the filter and choose **All**. Check **More actions → Switch context** if you have another engine. The list updates by itself every few seconds; use **Refresh** to read it at once.
- An **Offline** badge means Otto cannot reach the selected engine. If a different context is available, the page offers a switch. Check the destination before making any changes.

## Keyboard shortcuts

| Keys | Action |
| --- | --- |
| `←` / `→` | Switch sections while a section tab has focus. |
| `Home` / `End` | Go to the first or last tab. |

## Tips and limits

**Terminal** opens a shell in the selected container. Commands there can change its files and mounted data. Use **Logs** to read output without starting a shell. **Run container…** creates a new container.

## Related

- [CI/CD](#/walkthroughs/ci)
