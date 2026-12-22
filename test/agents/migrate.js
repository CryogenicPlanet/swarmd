// jscodeshift transform: migrate ONE method. Options: --method=send --prefix=res [--label=res]
// Real parse and print, no artificial delay.
module.exports = (file, { jscodeshift: j }, { method, prefix, label = prefix }) => {
  const root = j(file.source);
  root.find(j.AssignmentExpression, { left: { object: { name: prefix }, property: { name: method } } }).forEach(p => {
    let fn = p.node.right;
    while (fn.type === 'AssignmentExpression') fn = fn.right;
    if (fn.type !== 'FunctionExpression') return;
    j(fn.body).find(j.VariableDeclaration, { kind: 'var' }).forEach(d => { d.node.kind = 'let' });
    fn.body.body.unshift(j.template.statement([`trace('${label}.${method}');`]));
  });
  return root.toSource({ quote: 'single' });
};
