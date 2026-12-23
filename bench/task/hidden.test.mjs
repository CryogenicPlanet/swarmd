// What the agents never see. Usage: LIB=/path/to/commander node --test hidden.test.mjs
// One describe() for each feature of prompt.md. A feature works if all of its tests pass.
import assert from 'node:assert/strict';
import { describe, test, beforeEach, afterEach } from 'node:test';
import { pathToFileURL } from 'node:url';

const { Command, Option, Argument } = await import(pathToFileURL(`${process.env.LIB}/index.js`));

// A program that throws instead of exiting and keeps what it writes.
const make = (setup = (p) => p, name = 'app') => {
  const err = [], out = [];
  const p = new Command(name).exitOverride()
    .configureOutput({ writeErr: (s) => err.push(s), writeOut: (s) => out.push(s), getOutHelpWidth: () => 80, getErrHelpWidth: () => 80 });
  setup(p);
  const run = (...args) => p.parse(args, { from: 'user' });
  return { p, run, err: () => err.join(''), out: () => out.join('') };
};
const withOption = (o, more = (p) => p) => make((p) => more(p.addOption(o)));
const fails = (fn, code, text) => assert.throws(fn, (e) => {
  assert.equal(e.code, code);
  assert.equal(e.message, text);
  return true;
});
const invalid = (fn, text) => assert.throws(fn, (e) => e.code === 'commander.invalidArgument' && e.message.endsWith(text));
const clean = () => { for (const k of Object.keys(process.env)) if (k.startsWith('BENCH_')) delete process.env[k]; };
beforeEach(clean); afterEach(clean);

describe('01 option deprecated', () => {
  const opt = (m) => new Option('-o, --old <v>', 'old one').deprecated(m);
  test('warns once, with the message', () => { const c = withOption(opt('Use --new.')); c.run('--old', '1', '--old', '2'); assert.equal(c.err(), "warning: option '-o, --old <v>' is deprecated. Use --new.\n"); });
  test('no message', () => { const c = withOption(opt()); c.run('-o', '1'); assert.equal(c.err(), "warning: option '-o, --old <v>' is deprecated.\n"); });
  test('silent if not used', () => { const c = withOption(opt('x').default('d')); c.run(); assert.equal(c.err(), ''); });
  test('again in the next parse', () => { const c = withOption(opt()); c.run('-o', '1'); c.run('-o', '1'); assert.equal(c.err().match(/warning/g).length, 2); });
  test('last in the help', () => { const c = withOption(opt('x').default('d')); assert.match(c.p.helpInformation(), /old one \(default: "d", deprecated\)/); });
});

describe('02 option range', () => {
  const c = () => withOption(new Option('-p, --port <n>').range(1, 10));
  test('is a number', () => { const x = c(); x.run('--port', '7.5'); assert.equal(x.p.opts().port, 7.5); });
  test('the ends are allowed', () => { for (const n of ['1', '10']) { const x = c(); x.run('-p', n); assert.equal(x.p.opts().port, Number(n)); } });
  test('outside', () => { for (const n of ['0', '10.1']) invalid(() => c().run('--port', n), 'Allowed range is 1 to 10.'); });
  test('no number', () => { for (const n of ['abc', '5x']) invalid(() => c().run('--port', n), 'Allowed range is 1 to 10.'); });
});

describe('03 option integer', () => {
  const c = () => withOption(new Option('-n, --num <n>').integer());
  test('is a number', () => { for (const n of ['42', '0']) { const x = c(); x.run('-n', n); assert.equal(x.p.opts().num, Number(n)); } });
  test('negative', () => { const x = c(); x.run('--num=-3'); assert.equal(x.p.opts().num, -3); });
  test('no integer', () => { for (const n of ['1.5', 'abc', '5x']) invalid(() => c().run('--num', n), 'Not an integer.'); });
  test('empty', () => invalid(() => c().run('--num', ''), 'Not an integer.'));
});

describe('04 option split', () => {
  test('comma', () => { const c = withOption(new Option('--tags <list>').split()); c.run('--tags', 'a,b'); assert.deepEqual(c.p.opts().tags, ['a', 'b']); });
  test('one value', () => { const c = withOption(new Option('--tags <list>').split()); c.run('--tags', 'a'); assert.deepEqual(c.p.opts().tags, ['a']); });
  test('own separator', () => { const c = withOption(new Option('--tags <list>').split(':')); c.run('--tags', 'a:b,c'); assert.deepEqual(c.p.opts().tags, ['a', 'b,c']); });
  test('adds up', () => { const c = withOption(new Option('--tags <list>').split()); c.run('--tags', 'a,b', '--tags', 'c'); assert.deepEqual(c.p.opts().tags, ['a', 'b', 'c']); });
  test('without the default', () => { const c = withOption(new Option('--tags <list>').default(['x']).split()); c.run('--tags', 'a', '--tags', 'b'); assert.deepEqual(c.p.opts().tags, ['a', 'b']); });
});

describe('05 option requires', () => {
  const c = (names) => make((p) => p.addOption(new Option('--key <file>').requires(names)).option('--cert <file>').option('--ca-file <file>'));
  test('fails without', () => fails(() => c('cert').run('--key', 'k'), 'commander.missingDependency', "error: option '--key <file>' requires option '--cert <file>'"));
  test('fine with', () => { const x = c('cert'); x.run('--key', 'k', '--cert', 'c'); assert.equal(x.p.opts().key, 'k'); });
  test('array, camel case', () => fails(() => c(['cert', 'caFile']).run('--key', 'k', '--cert', 'c'), 'commander.missingDependency', "error: option '--key <file>' requires option '--ca-file <file>'"));
  test('fine if not used', () => { c('cert').run(); });
  test('a default counts for the other, not for itself', () => {
    make((p) => p.addOption(new Option('--key <f>').requires('cert')).option('--cert <f>', '', 'd')).run('--key', 'k');
    make((p) => p.addOption(new Option('--key <f>').default('d').requires('cert')).option('--cert <f>')).run();
  });
  test('from the environment', () => { process.env.BENCH_KEY = 'k'; fails(() => make((p) => p.addOption(new Option('--key <f>').env('BENCH_KEY').requires('cert')).option('--cert <f>')).run(), 'commander.missingDependency', "error: option '--key <f>' requires option '--cert <f>'"); });
});

describe('06 option maxValues', () => {
  const c = () => withOption(new Option('-f, --files <files...>').maxValues(2));
  const text = "error: option '-f, --files <files...>' accepts at most 2 values";
  test('fine up to the limit', () => { const x = c(); x.run('-f', 'a', 'b'); assert.deepEqual(x.p.opts().files, ['a', 'b']); });
  test('one too many', () => fails(() => c().run('-f', 'a', 'b', 'c'), 'commander.tooManyValues', text));
  test('spread over the line', () => fails(() => c().run('-f', 'a', '-f', 'b', '-f', 'c'), 'commander.tooManyValues', text));
  test('counts anew in the next parse', () => { const x = c(); x.run('-f', 'a', 'b'); x.run('-f', 'c', 'd'); assert.deepEqual(x.p.opts().files, ['c', 'd']); });
});

describe('07 option defaultFrom', () => {
  const c = (fn) => withOption(new Option('--port <n>').env('BENCH_PORT').defaultFrom(fn));
  test('used', () => { const x = c(() => 80); x.run(); assert.equal(x.p.opts().port, 80); assert.equal(x.p.getOptionValueSource('port'), 'default'); });
  test('not on the command line', () => { const x = c(() => assert.fail('called')); x.run('--port', '1'); assert.equal(x.p.opts().port, '1'); });
  test('not with the environment', () => { process.env.BENCH_PORT = '2'; const x = c(() => assert.fail('called')); x.run(); assert.equal(x.p.opts().port, '2'); });
  test('in a subcommand', () => { const x = make((p) => p.command('go').addOption(new Option('--port <n>').defaultFrom(() => 5)).action(() => {})); x.run('go'); assert.equal(x.p.commands[0].opts().port, 5); });
});

describe('08 option env fallbacks', () => {
  const o = () => new Option('--port <n>', 'port').env('BENCH_A', 'BENCH_B');
  test('second', () => { process.env.BENCH_B = '2'; const c = withOption(o()); c.run(); assert.equal(c.p.opts().port, '2'); assert.equal(c.p.getOptionValueSource('port'), 'env'); });
  test('first wins', () => { process.env.BENCH_A = '1'; process.env.BENCH_B = '2'; const c = withOption(o()); c.run(); assert.equal(c.p.opts().port, '1'); });
  test('help', () => assert.match(withOption(o()).p.helpInformation(), /port \(env: BENCH_A, BENCH_B\)/));
  test('one name as before', () => { const x = new Option('--port <n>', 'port').env('BENCH_A'); assert.equal(x.envVar, 'BENCH_A'); assert.equal(o().envVar, 'BENCH_A'); assert.match(withOption(x).p.helpInformation(), /\(env: BENCH_A\)/); });
});

describe('09 argument range', () => {
  const c = () => make((p) => p.addArgument(new Argument('<n>').range(1, 3)).action((n) => { p.got = n; }));
  test('is a number', () => { const x = c(); x.run('2'); assert.equal(x.p.got, 2); });
  test('outside', () => { for (const n of ['0', '4', 'x']) invalid(() => c().run(n), 'Allowed range is 1 to 3.'); });
});

describe('10 command deprecated', () => {
  const c = (m) => make((p) => p.command('old').deprecated(m).action(() => { p.before = p.seen(); }));
  const go = (m) => { const x = c(m); x.p.seen = x.err; x.run('old'); return x; };
  test('before the action', () => assert.equal(go('Use new.').p.before, "warning: command 'old' is deprecated. Use new.\n"));
  test('once, no message', () => assert.equal(go().err(), "warning: command 'old' is deprecated.\n"));
  test('silent for others', () => { const x = make((p) => { p.command('old').deprecated().action(() => {}); p.command('new').action(() => {}); }); x.run('new'); assert.equal(x.err(), ''); });
});

describe('11 command examples', () => {
  const list = [{ command: 'app --port 80', description: 'use port 80' }, { command: 'app' }];
  test('shown', () => assert.match(make((p) => p.examples(list)).p.helpInformation(), /\nExamples:\n {2}\$ app --port 80\n {4}use port 80\n {2}\$ app\n/));
  test('after options and commands', () => { const h = make((p) => { p.option('--x').examples(list).command('sub'); }).p.helpInformation(); assert.ok(h.indexOf('Examples:') > h.indexOf('Commands:') && h.indexOf('Commands:') > 0); });
  test('nothing without', () => assert.doesNotMatch(make().p.helpInformation(), /Examples/));
});

describe('12 command epilog', () => {
  test('last', () => assert.match(make((p) => p.option('--x').epilog('Read the manual.')).p.helpInformation(), /\n\nRead the manual\.\n*$/));
  test('after the examples', () => assert.match(make((p) => p.epilog('The end.').examples([{ command: 'app' }])).p.helpInformation(), /Examples:\n {2}\$ app\n\nThe end\.\n*$/));
});

describe('13 command hide', () => {
  const help = (f) => make((p) => { p.command('seen'); f(p.command('ghost')); }).p.helpInformation();
  test('hidden', () => { assert.doesNotMatch(help((c) => c.hide()), /ghost/); assert.match(help((c) => c.hide()), /seen/); });
  test('back again', () => assert.match(help((c) => c.hide().hide(false)), /ghost/));
  test('still runs', () => { let ran = 0; make((p) => p.command('ghost').hide().action(() => { ran++; })).run('ghost'); assert.equal(ran, 1); });
});

const git = () => make((p) => { p.command('remote').alias('r').command('add').alias('a'); p.command('push'); }, 'git').p;
describe('14 command getCommandByPath', () => {
  test('string', () => assert.equal(git().getCommandByPath('remote add').name(), 'add'));
  test('array', () => assert.equal(git().getCommandByPath(['remote', 'add']).name(), 'add'));
  test('aliases', () => assert.equal(git().getCommandByPath('r a').name(), 'add'));
  test('unknown', () => { const p = git(); assert.equal(p.getCommandByPath('remote nope'), undefined); assert.equal(p.getCommandByPath('nope add'), undefined); });
});

describe('15 command fullName', () => {
  test('nested', () => assert.equal(git().commands[0].commands[0].fullName(), 'git remote add'));
  test('top', () => assert.equal(git().fullName(), 'git'));
});

describe('16 command describe', () => {
  const c = () => make((p) => { p.description('A tool').option('-p, --port <n>', 'port', '80').requiredOption('--key <k>', 'key').addOption(new Option('--secret').hideHelp()).argument('<file>', 'a file').argument('[more...]', 'others').command('sub').alias('s').description('Below'); p.command('ghost', { hidden: true }); }).p.describe();
  test('all of it', () => assert.deepEqual(c(), {
    name: 'app', description: 'A tool', aliases: [],
    arguments: [{ name: 'file', description: 'a file', required: true, variadic: false }, { name: 'more', description: 'others', required: false, variadic: true }],
    options: [{ flags: '-p, --port <n>', description: 'port', mandatory: false, defaultValue: '80' }, { flags: '--key <k>', description: 'key', mandatory: true, defaultValue: undefined }],
    commands: [{ name: 'sub', description: 'Below', aliases: ['s'], arguments: [], options: [], commands: [] }],
  }));
  test('can be turned into JSON', () => assert.equal(JSON.parse(JSON.stringify(c())).commands[0].name, 'sub'));
});

describe('17 command config', () => {
  const c = () => make((p) => p.addOption(new Option('--port <n>').env('BENCH_PORT').default(1)).config({ port: 80 }));
  test('beats the default', () => { const x = c(); x.run(); assert.equal(x.p.opts().port, 80); assert.equal(x.p.getOptionValueSource('port'), 'config'); });
  test('environment wins', () => { process.env.BENCH_PORT = '2'; const x = c(); x.run(); assert.equal(x.p.opts().port, '2'); });
  test('command line wins', () => { const x = c(); x.run('--port', '3'); assert.equal(x.p.opts().port, '3'); });
  test('unknown name', () => fails(() => c().p.config({ nope: 1 }), 'commander.unknownConfigKey', "error: unknown config key 'nope'"));
});

describe('18 command allowAbbreviatedOptions', () => {
  const c = (...a) => make((p) => p.option('--verbose').option('--version-check').option('--port <n>').option('--por').allowAbbreviatedOptions(...a));
  test('unique', () => { const x = c(); x.run('--verb'); assert.equal(x.p.opts().verbose, true); });
  test('complete flag', () => { const x = c(); x.run('--por'); assert.deepEqual(x.p.opts(), { por: true }); });
  test('with =', () => { const x = make((p) => p.option('--port <n>').allowAbbreviatedOptions()); x.run('--po=80'); assert.equal(x.p.opts().port, '80'); });
  test('ambiguous', () => fails(() => c().run('--ver'), 'commander.ambiguousOption', "error: ambiguous option '--ver' could be: --verbose, --version-check"));
  test('off', () => { assert.throws(() => c(false).run('--verb'), { code: 'commander.unknownOption' }); assert.throws(() => make((p) => p.option('--verbose')).run('--verb'), { code: 'commander.unknownOption' }); });
});

describe('19 command exclusive', () => {
  const c = () => make((p) => p.option('--json').option('--yaml').option('--dry-run').exclusive('json', 'yaml', 'dryRun'));
  test('one', () => { const x = c(); x.run('--yaml'); assert.equal(x.p.opts().yaml, true); });
  test('two, in the order of names', () => fails(() => c().run('--dry-run', '--json'), 'commander.exclusiveOptions', "error: options '--json' and '--dry-run' cannot be used together"));
  test('defaults do not count', () => { make((p) => p.option('--a <v>', '', 'x').option('--b <v>').exclusive('a', 'b')).run('--b', '1'); });
  test('two groups', () => fails(() => make((p) => p.option('--a').option('--b').option('--c').option('--d').exclusive('a', 'b').exclusive('c', 'd')).run('--c', '--d'), 'commander.exclusiveOptions', "error: options '--c' and '--d' cannot be used together"));
});

describe('20 command requireOneOf', () => {
  const c = () => make((p) => p.option('--id <n>').option('--name <s>').requireOneOf('id', 'name'));
  test('one', () => { const x = c(); x.run('--name', 'n'); assert.equal(x.p.opts().name, 'n'); });
  test('none', () => fails(() => c().run(), 'commander.missingOneOf', "error: one of these options is required: '--id <n>', '--name <s>'"));
  test('a default is a value', () => { make((p) => p.option('--id <n>', '', '1').option('--name <s>').requireOneOf('id', 'name')).run(); });
});
