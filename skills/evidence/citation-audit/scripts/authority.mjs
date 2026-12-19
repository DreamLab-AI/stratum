// Shared by the UK and EU adapters. The member controls actual egress.
import {lstatSync, mkdirSync, writeFileSync} from 'node:fs';
import {join} from 'node:path';

const hosts = new Set(['www.legislation.gov.uk','caselaw.nationalarchives.gov.uk','publications.europa.eu']);
const limit = 32 * 1024 * 1024;

export async function authorityText(input, {headers,fetchImpl = fetch,timeoutMs = 60000}) {
  let url = new URL(input);
  const origin = url.origin;
  const signal = AbortSignal.timeout(timeoutMs);
  for (let hop = 0; hop <= 5; hop++) {
    if (url.protocol !== 'https:' || url.port || url.username || url.password ||
        !hosts.has(url.hostname) || url.origin !== origin) throw Error('Unapproved authority destination');
    const res = await fetchImpl(url.href,{headers,redirect:'manual',signal,credentials:'omit'});
    if (res.status !== 200) {
      await res.body?.cancel();
      if ([301,302,303,307,308].includes(res.status)) {
        const location = res.headers.get('location');
        if (!location) throw Error('Redirect without destination');
        url = new URL(location,url);
        // CELLAR returns an HTTP identifier for the XHTML it serves over TLS.
        // Upgrade only these identifiers before checking the origin again.
        if (origin === 'https://publications.europa.eu' && url.protocol === 'http:' &&
            url.hostname === 'publications.europa.eu' && !url.port &&
            url.pathname.startsWith('/resource/cellar/')) url.protocol = 'https:';
        continue;
      }
      if (res.status === 429) throw Error('Authority rate limit reached. Stop retrieval.');
      return {status:res.status,text:''};
    }
    const chunks = [];
    let bytes = 0;
    for await (const chunk of res.body) {
      bytes += chunk.length;
      if (bytes > limit) throw Error('Authority response exceeds 32 MiB');
      chunks.push(chunk);
    }
    return {status:200,text:Buffer.concat(chunks).toString('utf8')};
  }
  throw Error('Too many authority redirects');
}

// Matters must be private, locally prepared working directories.
export function checkMatter(root,manual) {
  for (const item of ['', 'work', 'sources', 'work/citations.json', 'work/manifest.json', manual]) {
    const stat = lstatSync(join(root,item),{throwIfNoEntry:false});
    if (stat && (['','work','sources'].includes(item) ? !stat.isDirectory() : !stat.isFile() || stat.nlink !== 1))
      throw Error('Unexpected link or entry in matter');
  }
  mkdirSync(join(root,'sources'),{recursive:true});
}

export function saveSource(root,file,body) {
  if (!/^[A-Za-z0-9][A-Za-z0-9_.()-]*\.txt$/.test(file)) throw Error('Invalid authority filename');
  writeFileSync(join(root,'sources',file),body,{flag:'wx',mode:0o600});
}
