const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const landing = path.join(__dirname, '../deploy/landing');

function page(name) {
    return fs.readFileSync(path.join(landing, name), 'utf8');
}

// The page without its words: the elements of the body in order, each with
// the attributes that place it, link it or show something. The English page
// sits one directory down, and it marks the Russian labels of the interface
// with `<span lang="ru">`, which the Russian page has no use for.
function skeleton(html) {
    const body = html.slice(html.indexOf('<body'));
    return [...body.matchAll(/<([a-z][a-z0-9]*)\b([^>]*)>/g)]
        .map(match => {
            const attributes = Object.fromEntries([...match[2].matchAll(/([a-z-]+)="([^"]*)"/g)]
                .map(attribute => [attribute[1], attribute[2]]));
            return { tag: match[1], attributes };
        })
        .filter(element => !(element.tag === 'span' && element.attributes.lang))
        .map(({ tag, attributes }) => {
            const kept = ['id', 'class', 'href', 'src', 'srcset']
                .filter(name => name in attributes)
                .map(name => {
                    const value = 'hreflang' in attributes && name === 'href'
                        ? '<the other language>'
                        : attributes[name].replace(/^\.\.\//, '');
                    return `${name}=${value}`;
                });
            return [tag, ...kept].join(' ');
        });
}

function commands(html) {
    return [...html.matchAll(/<code>([^<]*)<\/code>/g)]
        .map(match => match[1]);
}

// Two hand-written pages drift as soon as an edit lands in only one of them.
test('landing in Russian and English - compared without their words - same elements, links and commands', () => {
    const russian = page('index.html');
    const english = page('en/index.html');
    const message = 'deploy/landing/index.html and deploy/landing/en/index.html are one page in two languages: make the edit in both';
    assert.ok(skeleton(russian).includes('a href=http://127.0.0.1:9080'), 'the scan found no links');
    assert.deepEqual(skeleton(english), skeleton(russian), message);
    assert.deepEqual(commands(english), commands(russian), message);
});
