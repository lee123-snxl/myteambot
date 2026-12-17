# mcp.json

一个数组。每项有 id、name、command、args、env、enabled。

args 是字符串数组。env 是名字到值。enabled 为真才启动。旧数据没有这个文件时，当作没有服务。

删除一项会停掉对应进程。
