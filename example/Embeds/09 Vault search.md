# 09 Vault search

In Obsidian, `![[Old idea]]` finds the note by its name alone, in any folder.
mdviewer first checks a few exact places (without listing any folder):

1. the folder of this note (`Embeds`);
2. the vault root, with the path of the link (for example `![[Archive/2025/Old idea]]`);
3. the attachment folder (`Attachments`).

If the note is not there, mdviewer searches the file names of the vault, one time for
the page (`embed_search = yes`, the default). You should see the note from
`Archive/2025`:

![[Old idea]]

Two notes have the name "Shared name": `Other/Shared name.md` and
`Archive/Duplicate/Shared name.md`. As in Obsidian, the shorter path wins. You should
see "from the folder Other":

![[Shared name]]

To see the difference, set `embed_search = no` in `settings.ini` and open this page
again. Then both embeds are faded links; a click searches the vault and opens the
note. Most pages of this example use the search, because their notes are in `Notes`.

The log (`%LOCALAPPDATA%\mdviewer\logs\mdviewer.log`) has a line for each search, for
example `embeds: vault searched (35 files) in 1.2ms`.
