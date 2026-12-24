// Stands in for the model, so that you can see what an agent is given without using one: keeps the first request it
// gets (without headers) in the file it is told, and answers "ok". Usage: node fake-api.mjs <port> <file>
import http from 'node:http';
import fs from 'node:fs';
const [port, file] = process.argv.slice(2);
http.createServer((req, res) => {
  let body = '';
  req.on('data', (d) => { body += d; }).on('end', () => {
    const claude = req.url.startsWith('/v1/messages') && !req.url.includes('count_tokens');
    const codex = req.url.endsWith('/responses');
    if (!claude && !codex) return res.writeHead(404, { 'content-type': 'application/json' }).end('{}');
    // Claude Code also makes small requests on the side, such as one for a title. The one with tools is the real one.
    if ((codex || JSON.parse(body).tools?.length) && !fs.existsSync(file)) fs.writeFileSync(file, body);
    res.writeHead(200, { 'content-type': 'text/event-stream' });
    const send = (type, data) => res.write(`event: ${type}\ndata: ${JSON.stringify({ type, ...data })}\n\n`);
    if (claude) {
      send('message_start', { message: { id: 'msg_1', type: 'message', role: 'assistant', model: 'fake', content: [], stop_reason: null, stop_sequence: null, usage: { input_tokens: 1, output_tokens: 1 } } });
      send('content_block_start', { index: 0, content_block: { type: 'text', text: '' } });
      send('content_block_delta', { index: 0, delta: { type: 'text_delta', text: 'ok' } });
      send('content_block_stop', { index: 0 });
      send('message_delta', { delta: { stop_reason: 'end_turn', stop_sequence: null }, usage: { output_tokens: 1 } });
      send('message_stop', {});
    } else {
      const item = { type: 'message', role: 'assistant', id: 'm1', content: [{ type: 'output_text', text: 'ok' }] };
      send('response.created', { response: { id: 'r1' } });
      send('response.output_item.done', { output_index: 0, item });
      send('response.completed', { response: { id: 'r1', output: [item], usage: { input_tokens: 1, input_tokens_details: null, output_tokens: 1, output_tokens_details: null, total_tokens: 2 } } });
    }
    res.end();
  });
}).listen(Number(port), '127.0.0.1');
