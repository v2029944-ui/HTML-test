'use strict';

const fs = require('node:fs');
const path = require('node:path');

const rust = path.join(__dirname, 'src-tauri/src');
const output = path.join(__dirname, 'ipc-name-options.d.ts');
const supported = {
  String: 'string',
  bool: 'boolean',
  i64: 'number',
  usize: 'number',
  UnifiedNameOption: 'UnifiedNameOption',
  UnifiedWorkCounts: 'UnifiedWorkCounts',
  UnifiedNameOptions: 'UnifiedNameOptions'
};

function fieldType(rustType) {
  if (Object.hasOwn(supported, rustType)) return supported[rustType];
  const list = /^Vec<(.+)>$/.exec(rustType);
  if (list) return `Array<${fieldType(list[1])}>`;
  throw new Error(`Unsupported IPC field type: ${rustType}`);
}

function property(name, rustType, mayBeMissing) {
  const option = /^Option<(.+)>$/.exec(rustType);
  const type = fieldType(option ? option[1] : rustType);
  return `  ${name}${mayBeMissing ? '?' : ''}: ${type}${option && !mayBeMissing ? ' | null' : ''};`;
}

function interfaceDeclaration(name, fields) {
  return `export interface ${name} {\n${fields.join('\n')}\n}`;
}

function responseDeclaration(source, name) {
  const definition = new RegExp(`#\\[derive\\(Serialize\\)\\]\\s+pub struct ${name} \\{([\\s\\S]+?)\\n\\}`)
    .exec(source);
  if (!definition) throw new Error(`Missing expected Serialize definition for ${name}`);
  const fields = [];
  let mayBeMissing = false;
  for (const line of definition[1].trim().split('\n').map(line => line.trim())) {
    if (/^#\[serde\(skip_serializing_if = "(?:Vec::is_empty|Option::is_none|std::ops::Not::not)"\)\]$/.test(line)) {
      mayBeMissing = true;
      continue;
    }
    const field = /^pub (\w+): (.+),$/.exec(line);
    if (!field) throw new Error(`Unsupported serde declaration for ${name}: ${line}`);
    fields.push(property(field[1], field[2], mayBeMissing));
    mayBeMissing = false;
  }
  return interfaceDeclaration(name, fields);
}

function commandDeclaration(source) {
  const command = /^#\[tauri::command\]\s+pub async fn unified_name_options\(([\s\S]+?)\n\) -> Result<UnifiedNameOptions, String>/m
    .exec(source);
  if (!command) throw new Error('Expected the unified_name_options command with default Tauri argument casing');
  const fields = [];
  for (const line of command[1].trim().split('\n').map(line => line.trim())) {
    if (line === 'app: AppHandle,') continue;
    const field = /^(\w+): (.+),$/.exec(line);
    if (!field) throw new Error(`Unsupported Tauri command argument: ${line}`);
    const name = field[1].replace(/_([a-z])/g, (_, letter) => letter.toUpperCase());
    const optional = /^Option<(.+)>$/.exec(field[2]);
    fields.push(optional
      ? `  ${name}?: ${fieldType(optional[1])} | null;`
      : property(name, field[2], false));
  }
  return interfaceDeclaration('UnifiedNameOptionsArgs', fields);
}

const commands = fs.readFileSync(path.join(rust, 'commands/unified_commands.rs'), 'utf8');
const responses = fs.readFileSync(path.join(rust, 'analytics/presentation/unified_analytics.rs'), 'utf8');
const declarations = [
  commandDeclaration(commands),
  ...['UnifiedNameOption', 'UnifiedWorkCounts', 'UnifiedNameOptions']
    .map(name => responseDeclaration(responses, name))
];
const contract = '// Generated from Rust by npm run generate:ipc.\n\n' + declarations.join('\n\n') + '\n';

if (process.argv.includes('--write')) {
  fs.writeFileSync(output, contract);
} else if (fs.readFileSync(output, 'utf8').replace(/\r\n/g, '\n') !== contract) {
  throw new Error('IPC contract changed. Run npm run generate:ipc and update affected bridge calls.');
}
