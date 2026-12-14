// Markdown 渲染:AI 回复常带代码块、列表、加粗,纯文本展示没法读。
//
// 安全边界:markdown-it 默认不渲染原始 HTML(html: false),
// javascript: 之类的危险链接 scheme 也会被拦下 —— AI 回复的内容
// 可能被分析的文件「投毒」,但注入的 HTML 只会当纯文本显示,
// 不构成 XSS 面。不要打开 html 选项。
import MarkdownIt from "markdown-it";

const md = new MarkdownIt({
  html: false,
  linkify: false,
  breaks: false,
});

export function renderMarkdown(text) {
  return md.render(text);
}
