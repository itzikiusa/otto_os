// What an address looks like to a person, whatever the page put into it.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { addressParts, endOf, oneLine, TypedLogins, withoutLogin } from '../src/lib/webAddress.ts';
import { loadSource } from './sourceHarness.ts';

test('a name in front of the host is never part of the address', () => {
  assert.equal(withoutLogin('http://accounts.google.com@evil.example/user'), 'http://evil.example/user');
  assert.equal(withoutLogin('https://sam:hunter2@a.example/x?q=1#f'), 'https://a.example/x?q=1#f');
  for (const same of ['https://a.example/@sam', 'https://a.example', 'about:blank', '/Users/me/a@b.html', 'not an @ address']) assert.equal(withoutLogin(same), same);
});

test('a typed login is handed over once, to its own tab and address', () => {
  const l = new TypedLogins();
  assert.equal(l.keep('t', 'https://sam:pw@a.example/'), 'https://a.example/');
  assert.equal(l.take('other', 'https://a.example/'), 'https://a.example/');
  assert.equal(l.take('t', 'https://a.example/'), 'https://sam:pw@a.example/');
  assert.equal(l.take('t', 'https://a.example/'), 'https://a.example/');
  l.keep('t', 'https://sam:pw@a.example/');
  assert.equal(l.take('t', 'https://b.example/'), 'https://b.example/');
});

test('a page cannot start a second line or turn the direction', () => {
  assert.equal(oneLine('Sign in\nhttps://accounts.google.com\u2028now\u0007'), 'Sign in https://accounts.google.com now ');
  assert.equal(oneLine('a\u202Emoc.elgoog'), 'amoc.elgoog');
  assert.equal(oneLine('שלום עולם'), 'שלום עולם');
});

test('the end of a host stands out, in doubt with one name more', () => {
  const site = (url: string) => addressParts(url)?.site;
  assert.equal(site('https://accounts.google.com.signin.evil.example/x'), 'evil.example');
  assert.equal(site('https://www.bbc.co.uk/news'), 'bbc.co.uk');
  assert.equal(site('https://sam.github.io/x'), 'sam.github.io');
  assert.equal(site('http://127.0.0.1:5173/'), '127.0.0.1:5173');
  assert.equal(site('http://[::1]:80/'), '[::1]:80');
  assert.equal(site('http://localhost:3000'), 'localhost:3000');
  assert.equal(addressParts('/Users/me/a.html'), null);
  assert.equal(addressParts('about:blank'), null);
  const url = 'https://a.b.example:8443/p?q=1#f';
  assert.equal(Object.values(addressParts(url)!).join(''), url, 'nothing is left out');
  assert.equal(endOf('accounts.google.com.evil.example', 14), '….evil.example');
});

test('on a shared ending the customer is named, not the host of them all', () => {
  const site = (host: string) => addressParts(`https://${host}/x`)!.site;
  // In front of each: a name the customer picked to look like someone else.
  for (const own of [
    'sam.appspot.com', 'sam.uc.r.appspot.com', 'sam.sharepoint.com', 'sam.r2.dev', 'sam.eu.org', 'sam.uk.com', 'sam.me.uk', 'sam.co.uk',
    'sam.cloudfront.net', 'sam.web.app', 'sam.firebaseapp.com', 'sam.pages.dev', 'sam.workers.dev', 'sam.github.io', 'sam.gitlab.io',
    'sam.netlify.app', 'sam.vercel.app', 'sam.onrender.com', 'sam.herokuapp.com', 'sam.ngrok-free.app', 'sam.eu.ngrok.io', 'sam.trycloudflare.com',
    'sam.up.railway.app', 'sam.blogspot.com', 'sam.blogspot.co.uk', 'sam.ts.net', 'sam.r2.cloudflarestorage.com',
  ]) {
    assert.equal(site(own), own);
    assert.equal(site(`accounts.google.com.${own}`), own);
  }
  // Clouds with a service and a region in between: all of it.
  for (const all of [
    'login.blob.core.windows.net', 'login.z13.web.core.windows.net', 'login.azureedge.net', 'login.azurewebsites.net',
    'login-a1b2.westeurope-01.azurewebsites.net', 'login.westeurope.cloudapp.azure.com', 'login.a.run.app', 'login-12.europe-west1.run.app',
    's3.amazonaws.com', 'login.s3.amazonaws.com', 'login.s3.eu-west-1.amazonaws.com', 'login.s3-eu-west-1.amazonaws.com',
    'login.s3-website-us-east-1.amazonaws.com', 'login.s3.dualstack.eu-west-1.amazonaws.com', 'login.s3.cn-north-1.amazonaws.com.cn',
    'login.s3-website.eu-central-1.amazonaws.com', 'login.storage.googleapis.com',
  ]) assert.equal(site(all), all);
  // A name that only ends like one of them is somebody's own.
  assert.equal(site('login.notwindows.net'), 'notwindows.net');
  assert.equal(site('login.myamazonaws.com'), 'myamazonaws.com');
  assert.equal(site('www.mygithub.io'), 'mygithub.io');
  assert.equal(site('github.io.evil.example'), 'evil.example');
});

test('one dot at the end of a host changes nothing', () => {
  const site = (host: string) => addressParts(`https://${host}/x`)!.site;
  assert.equal(site('accounts.google.com.evil.example.'), 'evil.example.');
  assert.equal(site('accounts.google.com.evil.example.:8443'), 'evil.example.:8443');
  assert.equal(site('a.sam.github.io.'), 'sam.github.io.');
  assert.equal(site('LOGIN.Blob.Core.Windows.NET.'), 'LOGIN.Blob.Core.Windows.NET.');
  assert.equal(site('127.0.0.1.'), '127.0.0.1.');
  assert.equal(site('a.evil.example..'), 'a.evil.example..', 'what makes no sense is shown whole');
  const url = 'https://a.sam.github.io.:8443/p?q=1#f';
  assert.equal(Object.values(addressParts(url)!).join(''), url, 'nothing is left out');
});

test('a yes to one local page is not a yes to the next in its place', () => {
  const { localPages } = loadSource(new URL('../src/modules/browser/localPages.svelte.ts', import.meta.url), {});
  localPages.set('tab', '/Users/me/Downloads/a.html', { folder: true });
  localPages.set('tab', '/Users/me/Downloads/a.html', { told: true });
  assert.equal(JSON.stringify(localPages.get('tab', '/Users/me/Downloads/a.html')), JSON.stringify({ folder: true, told: true, toldModules: false }));
  assert.equal(localPages.get('tab', '/Users/me/Downloads/evil.html').folder, false);
  assert.equal(localPages.get('other', '/Users/me/Downloads/a.html').folder, false);
  localPages.set('tab', '/Users/me/Downloads/evil.html', { told: true });
  assert.equal(localPages.get('tab', '/Users/me/Downloads/evil.html').folder, false);
  assert.equal(localPages.get('tab', '/Users/me/Downloads/a.html').folder, false, 'nor does the first come back');
  localPages.forget('tab');
  assert.equal(localPages.get('tab', '/Users/me/Downloads/evil.html').told, false);
});
