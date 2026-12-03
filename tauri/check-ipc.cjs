'use strict';

const fs = require('node:fs');
const path = require('node:path');

const rust = path.join(__dirname, 'src-tauri/src');
const output = path.join(__dirname, 'ipc-contract.d.ts');
const unifiedCommands = 'commands/unified_commands.rs';
const unifiedResponses = 'analytics/presentation/unified_analytics.rs';
const importCommands = 'commands/native_import.rs';
const analysisCommands = 'commands/native_analysis_queries.rs';

const structures = [
  ['UnifiedNameOption', unifiedResponses],
  ['UnifiedWorkCounts', unifiedResponses],
  ['UnifiedNameOptions', unifiedResponses],
  ['SheetMapping', 'storage.rs', 'Deserialize'],
  ['Rule', 'storage.rs', 'Deserialize'],
  ['NativeWorksheet', importCommands],
  ['NativeReportCursor', 'main.rs', 'Serialize, Deserialize'],
  ['NativeAnalysisProgress', analysisCommands]
];
const commands = [
  ['unified_name_options', unifiedCommands, 'UnifiedNameOptionsArgs', 'UnifiedNameOptions'],
  ['native_import_sheets', importCommands, 'NativeImportSheetsArgs', 'Vec<NativeWorksheet>'],
  ['native_analysis_index_page', analysisCommands, 'NativeAnalysisIndexPageArgs', 'NativeAnalysisProgress']
];
const primitives = {
  String: 'string',
  "&'static str": 'string',
  bool: 'boolean',
  i64: 'number',
  u16: 'number',
  u32: 'number',
  usize: 'number'
};
const structureNames = new Set(structures.map(([name]) => name));
const readRust = file => fs.readFileSync(path.join(rust, file), 'utf8').replace(/\r\n/g, '\n');
const camelCase = name => name.replace(/_([a-z])/g, (_, letter) => letter.toUpperCase());
const compactAttribute = attribute => attribute.replace(/\s*([=,])\s*/g, '$1');

function fieldType(rustType) {
  if (Object.hasOwn(primitives, rustType)) return primitives[rustType];
  if (rustType === 'crate::storage::Rule') return 'Rule';
  if (structureNames.has(rustType)) return rustType;
  const list = /^Vec<(.+)>$/.exec(rustType);
  if (list) return `Array<${fieldType(list[1])}>`;
  const map = /^HashMap<String, (.+)>$/.exec(rustType);
  if (map) return `Record<string, ${fieldType(map[1])}>`;
  throw new Error(`Unsupported IPC field type: ${rustType}`);
}

function property(name, rustType, {optional = false, omitNull = false} = {}) {
  const option = /^Option<(.+)>$/.exec(rustType);
  const type = fieldType(option ? option[1] : rustType);
  return `  ${name}${optional ? '?' : ''}: ${type}${option && !omitNull ? ' | null' : ''};`;
}

function interfaceDeclaration(name, fields) {
  return `export interface ${name} {\n${fields.join('\n')}\n}`;
}

// Read only the Rust/serde forms used by these contracts. Unknown attributes fail the check.
function structDeclaration(name, file, direction = 'Serialize') {
  const definition = new RegExp(
    `^((?:#\\[[^\\n]+\\]\\n)+)(?:pub(?:\\(crate\\))? )?struct ${name} \\{([^}]+)\\n\\}`,
    'm'
  ).exec(readRust(file));
  const attributes = definition?.[1].trim().split('\n') ?? [];
  const derives = attributes.flatMap(attribute =>
    /^#\[derive\(([^)]+)\)\]$/.exec(attribute)?.[1].split(/,\s*/) ?? []);
  if (!direction.split(', ').every(trait => derives.some(derive => derive.replace(/^serde::/, '') === trait))) {
    throw new Error(`Missing expected ${direction} definition for ${name}`);
  }
  const serdeAttributes = attributes.filter(attribute => !attribute.startsWith('#[derive('));
  if (serdeAttributes.length > 1 || serdeAttributes.some(attribute =>
    !/^#\[serde\(rename_all="camelCase"(?:,deny_unknown_fields)?\)\]$/.test(compactAttribute(attribute)))) {
    throw new Error(`Unsupported serde declaration for ${name}: ${serdeAttributes.join(' ')}`);
  }
  const fields = [];
  let rename;
  let optional = false;
  let omitNull = false;
  for (const line of definition[2].trim().split('\n').map(line => line.trim())) {
    const serde = compactAttribute(line);
    const renamed = /^#\[serde\(rename="(\w+)"(,skip_serializing_if="Option::is_none")?\)\]$/.exec(serde);
    if (renamed) {
      rename = renamed[1];
      optional = omitNull = Boolean(renamed[2]);
      continue;
    }
    if (direction === 'Serialize' && /^#\[serde\(skip_serializing_if="(?:Vec::is_empty|Option::is_none|std::ops::Not::not)"\)\]$/.test(serde)) {
      optional = omitNull = true;
      continue;
    }
    if (direction === 'Deserialize' && /^#\[serde\(default(?:,skip_serializing_if="Option::is_none"(?:,deserialize_with="present_option")?)?\)\]$/.test(serde)) {
      optional = true;
      omitNull = serde.includes('deserialize_with');
      continue;
    }
    const field = /^(?:pub )?(\w+): (.+),$/.exec(line);
    if (!field) throw new Error(`Unsupported serde declaration for ${name}: ${line}`);
    const key = rename || (serdeAttributes.length ? camelCase(field[1]) : field[1]);
    const optionalInput = direction === 'Deserialize' && field[2].startsWith('Option<');
    fields.push(property(key, field[2], {optional: optional || optionalInput, omitNull}));
    rename = undefined;
    optional = false;
    omitNull = false;
  }
  return interfaceDeclaration(name, fields);
}

function commandDeclaration(command, file, args, result) {
  const signature = new RegExp(
    `^#\\[tauri::command\\]\\n(?:pub )?async fn ${command}\\(([^)]*)\\) -> Result<([^,\\n]+), String> \\{`,
    'm'
  ).exec(readRust(file));
  if (!signature || signature[2] !== result) {
    throw new Error(`Expected the ${command} command to return ${result} with default Tauri argument casing`);
  }
  const fields = [];
  for (const line of signature[1].trim().split('\n').map(line => line.trim())) {
    if (/^app: (?:tauri::)?AppHandle,$/.test(line)) continue;
    const field = /^(\w+): (.+),$/.exec(line);
    if (!field) throw new Error(`Unsupported ${command} argument: ${line}`);
    fields.push(property(camelCase(field[1]), field[2], {optional: field[2].startsWith('Option<')}));
  }
  return interfaceDeclaration(args, fields);
}

const declarations = [
  ...commands.map(command => commandDeclaration(...command)),
  ...structures.map(structure => structDeclaration(...structure)),
  interfaceDeclaration('IpcReadCommands', commands.map(([command, , args, result]) =>
    `  ${command}: { args: ${args}; result: ${fieldType(result)} };`))
];
const contract = '// Generated from Rust by npm run generate:ipc.\n\n' + declarations.join('\n\n') + '\n';

if (process.argv.includes('--write')) {
  fs.writeFileSync(output, contract);
} else if (fs.readFileSync(output, 'utf8').replace(/\r\n/g, '\n') !== contract) {
  throw new Error('IPC contract changed. Run npm run generate:ipc and update affected bridge calls.');
}
