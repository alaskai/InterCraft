InterCraft
==========

Watch an LLM build a parametric CAD model, one step at a time.

To start: double-click intercraft.exe. Nothing needs installing. Everything it
needs (Python, the geometry worker) is in this folder, so keep the folder together.

Windows may warn "Windows protected your PC", because this build is not signed.
Choose "More info", then "Run anyway".

First time:
  1. Open Settings and choose how to chat: your own Claude Code (a Claude Pro or
     Max plan), an Anthropic API key, or an OpenAI-compatible server.
  2. Describe a part in the chat.

Your projects are in Documents\InterCraft Projects. Settings are in
%APPDATA%\InterCraft. Built parts are cached in %TEMP%\intercraft-cache and are
safe to delete.

To remove InterCraft, delete this folder (and, if you like, the folders above).

Only open projects from people you trust: the model's steps are Python code. A
restricted sandbox limits what they can do, but it is not a full security boundary.

Licence: MIT (LICENSE). Third-party software: THIRD-PARTY-NOTICES.txt.
