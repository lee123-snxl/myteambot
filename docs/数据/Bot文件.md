# bots.json

一个数组。每项有 id、name、prompt、providerId、model，可以有 folder、search、searchProviderId、terminal、mcp。

prompt、providerId、model、folder 可以没有。folder 是已有文件夹的绝对路径。空或没有表示单聊时不读写文件夹。search 为真才联网搜索。searchProviderId 是搜索提供方编号。terminal 为 ask 或 allow，空或没有表示关闭。mcp 为真才使用 MCP。旧记录没有这些字段时，都当作关闭。
