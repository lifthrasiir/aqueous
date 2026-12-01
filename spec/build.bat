@rem The core, then the documents extending it (as the Makefile does).
@pipx run bikeshed spec index.bs index.html || exit /b
@python anchors.py index.html ../index.html core-anchors.include || exit /b
@for %%d in (recovery optional-metadata shorthand) do @(if not exist %%d mkdir %%d) & pipx run bikeshed spec %%d.bs %%d\index.html
