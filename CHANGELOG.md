# Changelog

## 0.1.0 (first release, not published yet)

A Windows desktop app that lets a language model design parametric CAD parts while you watch.

- Live 3D viewer. Every step the model makes lands on screen, with a timeline, an Inspector and undo for every change.
- Chat with your own Claude Code (a Claude plan), the Anthropic API, or an OpenAI-compatible server (OpenAI, OpenRouter, Ollama, LM Studio).
- Tools for the model: edit parts, measure, check fit and clearances, check printability, standard fasteners, joints and motion, and pictures of the model.
- STEP import (including big assemblies split into parts and groups) and STEP and STL export.
- An MCP server (`intercraft-mcp.exe`), so Claude Code and other agent apps can drive the same project.
- Beginner and expert explanation levels, light and dark themes.

Known limits:

- Windows only.
- The exe is not code signed, so Windows shows a warning the first time.
- Steps are Python code. A sandbox limits what they can do, but it is not a full security boundary, so only open projects you trust.
- The build cache in the temp folder is never cleared automatically.
- If the graphics driver is lost, the app has to be restarted.
