import test from 'node:test';
import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import { format, translate, languageList, validLanguageTag } from '../src/i18n-core.mjs';

const directory = new URL('../src/locales/', import.meta.url);
const locales = Object.fromEntries(
  readdirSync(directory).filter((file) => file.endsWith('.json')).map((file) => [file.replace('.json', ''), JSON.parse(readFileSync(new URL(file, directory), 'utf8'))]),
);

test('format fills placeholders and leaves unknown ones visible', () => {
  assert.equal(format('Hi {name}, {x}', { name: 'Ana' }), 'Hi Ana, {x}');
  assert.equal(format('plain'), 'plain');
});

test('translate falls back to the default language, then the given fallback, then the key', () => {
  const sample = { en: { a: 'A {n}', b: 'B' }, es: { a: 'Á {n}' } };
  assert.equal(translate(sample, 'es', 'en', 'a', { n: 1 }), 'Á 1');
  assert.equal(translate(sample, 'es', 'en', 'b'), 'B');
  assert.equal(translate(sample, 'es', 'en', 'zzz', {}, 'fallback'), 'fallback');
  assert.equal(translate(sample, 'es', 'en', 'zzz'), 'zzz');
  assert.equal(translate(sample, 'fr', 'en', 'a', { n: 2 }), 'A 2');
});

test('languages come from the locale files and name themselves', () => {
  const list = languageList(locales);
  assert.deepEqual(list.map((language) => language.code).sort(), Object.keys(locales).sort());
  assert.ok(list.some((language) => language.code === 'es' && language.name === 'Español'));
  assert.ok(Object.keys(locales).includes('en'));
});

test('every language defines exactly the keys English defines, with the same placeholders', () => {
  const placeholders = (text) => [...text.matchAll(/\{(\w+)\}/g)].map((match) => match[1]).sort().join(',');
  for (const [code, dictionary] of Object.entries(locales)) {
    assert.deepEqual(Object.keys(dictionary).sort(), Object.keys(locales.en).sort(), code);
    for (const [key, text] of Object.entries(dictionary)) {
      assert.equal(placeholders(text), placeholders(locales.en[key]), `${code}:${key}`);
    }
  }
});

test('language tags are BCP 47-like', () => {
  for (const tag of ['en', 'es', 'pt-BR', 'zh-Hant-TW']) assert.ok(validLanguageTag(tag), tag);
  for (const tag of ['', 'e', '--flag', 'en US', 42, null]) assert.ok(!validLanguageTag(tag), String(tag));
});
