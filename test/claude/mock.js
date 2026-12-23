// A stand-in for the model: sends Claude Code a fixed list of tool calls, so its file access can be
// tested without a paid run. The main agent starts 6 subagents; each keeps changing its own line.
const http = require('http'), fs = require('fs');
const dir = process.argv[2], port = +process.argv[3];
let n = 0;
const text = c => typeof c === 'string' ? c : (c || []).map(b => b.text || '').join('\n');
function plan(body) {
  const first = text(body.messages[0]?.content), tools = (body.tools || []).map(t => t.name);
  const turns = body.messages.filter(m => m.role === 'assistant').length;
  const use = (name, input) => ({ type: 'tool_use', id: `toolu_${String(++n).padStart(20, '0')}`, name, input });
  const all = body.messages.map(m => text(m.content)).join('\n');
  const sub = all.match(/SUBAGENT (\d+)/) && !/MAINTASK/.test(all) ? +all.match(/SUBAGENT (\d+)/)[1] : null;
  if (!tools.length) return [{ type: 'text', text: 'ok' }];
  if (sub !== null) {
    // Reads once, then changes its own line EDITS times. Even subagents share one file, odd ones have their own.
    const f = `${dir}/${sub % 2 ? 'own' + sub : 'shared'}.txt`, E = +process.env.EDITS || 6;
    if (turns === 0) return [use('Read', { file_path: f })];
    if (turns > E) return [{ type: 'text', text: 'done' }];
    const was = turns === 1 ? '' : `mine ${sub} v${turns - 1}\n`;
    return [use('Edit', { file_path: f, old_string: `slot ${sub}\n${was}`, new_string: `slot ${sub}\nmine ${sub} v${turns}\n`, replace_all: false })];
  }
  const agent = tools.find(t => t === 'Agent' || t === 'Task');
  if (/MAINTASK/.test(all) && turns === 0 && agent)
    return [0, 1, 2, 3, 4, 5].map(i => use(agent, { description: `part ${i}`, prompt: `SUBAGENT ${i}`, subagent_type: 'general-purpose' }));
  return [{ type: 'text', text: 'done' }];
}
http.createServer((q, r) => {
  let s = ''; q.on('data', d => s += d); q.on('end', () => {
    fs.appendFileSync(`${dir}.http`, `${q.method} ${q.url} ${s.length}\n`);
    if (!q.url.includes('/v1/messages') || q.url.includes('count_tokens')) { r.setHeader('content-type', 'application/json'); return r.end('{"input_tokens":10}'); }
    const body = JSON.parse(s), content = plan(body);
    setTimeout(() => {
    const stop = content.some(c => c.type === 'tool_use') ? 'tool_use' : 'end_turn';
    const msg = { id: `msg_${++n}`, type: 'message', role: 'assistant', model: body.model, content, stop_reason: stop, stop_sequence: null, usage: { input_tokens: 10, output_tokens: 10 } };
    if (!body.stream) { r.setHeader('content-type', 'application/json'); return r.end(JSON.stringify(msg)); }
    r.setHeader('content-type', 'text/event-stream');
    const ev = (t, d) => r.write(`event: ${t}\ndata: ${JSON.stringify({ type: t, ...d })}\n\n`);
    ev('message_start', { message: { ...msg, content: [], stop_reason: null } });
    content.forEach((c, index) => {
      ev('content_block_start', { index, content_block: c.type === 'text' ? { type: 'text', text: '' } : { ...c, input: {} } });
      ev('content_block_delta', { index, delta: c.type === 'text' ? { type: 'text_delta', text: c.text } : { type: 'input_json_delta', partial_json: JSON.stringify(c.input) } });
      ev('content_block_stop', { index });
    });
    ev('message_delta', { delta: { stop_reason: stop, stop_sequence: null }, usage: { output_tokens: 10 } });
    ev('message_stop', {}); r.end();
    }, (0.5 + Math.random()) * (+process.env.THINK || 0));
  });
}).listen(port, '127.0.0.1');
