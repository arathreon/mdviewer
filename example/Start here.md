# mdviewer example vault

This folder is a small Obsidian vault (it has an `.obsidian` folder). It shows how
mdviewer shows **embedded notes**: `![[Note]]` shows the content of another note in a
box. Open this file with mdviewer:

```
cargo run -- "example/Start here.md"
```

Then open the pages below. Each page says what you should see.

1. [[Embeds/01 Whole note|01 Whole note]]: a whole note, without its front matter
2. [[Embeds/02 Section|02 Section]]: only the section of one heading
3. [[Embeds/03 Title and alias|03 Title and alias]]: the title of the box
4. [[Embeds/04 Nested|04 Nested]]: embeds inside embeds, and the depth limit
5. [[Embeds/05 Loops|05 Loops]]: a note that embeds itself
6. [[Embeds/06 Footnotes|06 Footnotes]]: each box has its own footnotes
7. [[Embeds/07 Folders|07 Folders]]: links and images in a box use the folder of the embedded note
8. [[Embeds/08 Not found|08 Not found]]: missing notes, missing headings, block references, images
9. [[Embeds/09 Vault search|09 Vault search]]: how mdviewer finds a note by its name alone
10. [[Embeds/10 Layout|10 Layout]]: embeds in a sentence, in a list and in a callout
11. [[Embeds/11 Rich content|11 Rich content]]: math, diagrams, code and tables in a box
12. [[Embeds/12 Many embeds|12 Many embeds]]: the limit for the number of embeds on a page

The settings for embeds are in `%APPDATA%\mdviewer\settings.ini`:

```ini
# levels of embeds inside embeds (0 to 10; 0: embeds are links)
embed_depth = 5
# embedded notes on one page (1 to 1000)
embed_limit = 100
# search the vault for a note by its name alone
embed_search = yes
```

mdviewer reads the settings when it starts. After a change, close mdviewer and open
it again.
