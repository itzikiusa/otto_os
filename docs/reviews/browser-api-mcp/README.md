# Browser, API and MCP review

Open the [interactive comparison](../../design/browser-api-mcp.html) in a browser to try ten layouts per page. The gallery uses sample data. The captures below show Otto connected to an isolated test daemon in Chromium.

| View | Light | Dark |
| --- | --- | --- |
| Browser 03 separates files on the connected Mac from files on the current device. | ![New tab](browser-start-light.png) | ![New tab](browser-start-dark.png) |
| Both locations are visible on a phone. | ![Mobile file choices](browser-start-phone-light.png) | ![Mobile file choices](browser-start-phone-dark.png) |
| API 03 keeps the address and Send above the request fields and response. The example uses a fixture for the invoice response. | ![Request and response](api-send-light.png) | ![Request and response](api-send-dark.png) |
| Phone shortcuts let you move back to the edited request after a send. | ![Mobile request](api-request-phone-light.png) | ![Mobile request](api-request-phone-dark.png) |
| MCP 09 shows enabled tools, write access and pending approvals together. | ![Overview](mcp-home-light.png) | ![Overview](mcp-home-dark.png) |
| All and None sit beside the selected count. | ![Catalog](mcp-tools-light.png) | ![Catalog](mcp-tools-dark.png) |
| Searching limits the selection to matching tools. | ![Mobile search](mcp-match-phone-light.png) | ![Mobile search](mcp-match-phone-dark.png) |

## Interaction checks

- Open the comparison through the Browser address bar on a remote web client. It starts with scripts off. Confirm **Run scripts…**, choose API 03 and press **Send** inside the mockup. Switching away and returning resets permission.
- Send an edited request with the keyboard. Check that one request runs, inspect the JSON and return to the original URL on a phone.
- Search the MCP catalog and check that one confirmed bulk edit preserves unrelated tools. Clear a restricted token selection and verify it cannot issue an unrestricted token.
- Open a terminal link after moving between sessions. Verify a single open and ensure a second deliberate click still works.
