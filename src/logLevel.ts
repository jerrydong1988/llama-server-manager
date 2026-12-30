export const classifyLogLevel = (text: string): 'info' | 'warning' | 'error' => {
  const normalized = text.trim().toLowerCase()
  // llama.cpp emits a single letter after elapsed time. Gufo leads with
  // a timestamp and [LEVEL] [component], even for recoverable failures.
  const marker = /^(?:\[[^\]]+\]\s*|\d[\d:.,-]*\s+)*?(?:\[(info|warn(?:ing)?|error|debug|fatal|[iwedf])\]|([iwedf])(?=[:\s]))/.exec(normalized)
  const level = marker?.[1] ?? marker?.[2] ?? /(?:^|\s)level=(info|warn(?:ing)?|error|debug|fatal)(?=\s|$)/.exec(normalized)?.[1]
  if (level) {
    if (level.startsWith('w')) return 'warning'
    return level.startsWith('e') || level.startsWith('f') ? 'error' : 'info'
  }
  if (/(?:^|\s)event=load_failed(?=\s|$)/.test(normalized)) return 'error'
  if (/\b(?:no errors?|errors?\s*[=:]\s*0|failed\s*[=:]\s*0)\b/.test(normalized)
    || /(?:无错误|错误\s*[=:]\s*0|失败\s*[=:]\s*0)/.test(normalized)) return 'info'
  if (/(?:^|[\s[({:])(fatal|panic|exception|errors?|fail(?:ed|ure)?)(?:[\s\])}:]|$)/.test(normalized)
    || /(?:错误|失败|异常|致命)/.test(normalized)) return 'error'
  if (/(?:^|[\s[({:])(warn|warning)(?:[\s\])}:]|$)/.test(normalized)
    || /(?:警告|提醒|警示)/.test(normalized)) return 'warning'
  return 'info'
}
