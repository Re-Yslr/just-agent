# fixtures/catalog

JA-06 的只读测试夹具。测试若需要写入会先复制到临时目录，绝不在这里原地修改。

- `library/`：应用技能库样例（目录技能 `frontend`、`pdf-tools` 与独立 Markdown `quick-notes.md`）。
- `invalid/`：缺 description、非法 name、重名和缺 frontmatter 的无效技能。
- `project/`：可信项目样例，含 `.agents/skills` 与 `.pi/skills`；`agents-review` 在两个项目目录重名。
- `zips/valid-skill.zip`：含 `zip-skill/SKILL.md` 与附带 `notes.txt` 的合法压缩包。
- `zips/bad.zip`：损坏的压缩包。
- `zips/zip-slip.zip`：包含 `../evil.txt` 的路径穿越压缩包。
