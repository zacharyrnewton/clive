# Reusable libraries

Keep engine code independent of application entry points. Add a library when
there is real behavior to share or a boundary to enforce. Libraries must not
depend on packages in `apps/`.
