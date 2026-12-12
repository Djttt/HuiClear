//! AI 层:本地/端侧模型接入
//! 计划:先支持 Ollama HTTP API(localhost:11434),后续可选内嵌 candle/llama.cpp
//! 定位:语义去重、自然语言查询、清理建议 —— 只输出建议,不直接删除

/// AI 建议(占位)
pub struct AiSuggestion {
    pub title: String,
    pub reason: String,
}

/// 检查本地 Ollama 是否可用(占位,后续用 reqwest 实现)
pub fn local_model_status() -> &'static str {
    "not_connected"
}
