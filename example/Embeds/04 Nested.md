# 04 Nested

`![[Level 1]]` embeds a chain of notes: level 1 embeds level 2, level 2 embeds level 3,
and so on, up to level 6.

You should see levels 1 to 5, each box inside the box before it. Level 6 does not
show; its box says "Not shown: more than 5 levels of embedded notes".

![[Level 1]]

To see the limit earlier, set `embed_depth = 2` in `settings.ini` and open this page
again. With `embed_depth = 0`, `![[Level 1]]` is only a link.
