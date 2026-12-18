# Ask your data

`/app/chat`: ask questions about your own trips in plain language ("Which of my trips last
month used the most fuel per 100 km?"). An AI agent answers by querying your recorded telemetry
through read-only tools; it does not estimate.

![Ask your data](screenshots/chat-desktop.png)

- Needs an **OpenRouter API key** in [Settings](settings.md#ai-route-analysis-openrouter). The key is
  stored encrypted and usage is billed to your OpenRouter account.
- **Focus** limits the conversation to one car.
- Answers stream in as they are generated and can be cancelled. Past conversations are listed
  under **Recent**.
- Answers are rendered as sanitized Markdown: no raw HTML, no images, https links only.

![Ask your data, mobile](screenshots/chat-mobile.png)

To use your data from an external AI client (Claude Desktop, an IDE agent) instead, create an
[agent token](settings.md#mcp-access-and-agent-tokens).
