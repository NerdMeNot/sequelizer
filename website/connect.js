'use strict';
// The steps for one database, one way there and one way to sign in. What it says is the form's own
// (connect/form_view.rs, through.rs, cloud.rs, store.rs, file.rs, lake.rs): correct it when they change.
{
  const $ = s => document.querySelector(s);
  const make = (tag, cls, ...inside) => { const e = document.createElement(tag); if (cls) e.className = cls; e.append(...inside.filter(x => x != null)); return e; };
  // `code` in a sentence.
  const words = text => text.split('`').map((part, i) => i % 2 ? make('code', '', part) : part);

  const engines = {
    postgresql: { name: 'PostgreSQL', img: 'postgres', port: 5432, url: 'postgres', kind: 'server' },
    mysql: { name: 'MySQL', img: 'mysql', port: 3306, url: 'mysql', kind: 'server' },
    mariadb: { name: 'MariaDB', img: 'mariadb', port: 3306, url: 'mariadb', kind: 'server' },
    sqlite: { name: 'SQLite', img: 'sqlite', kind: 'sqlite' },
    turso: { name: 'Turso', img: 'libsql', kind: 'turso' },
    duckdb: { name: 'DuckDB', img: 'duckdb', kind: 'duckdb' },
    ducklake: { name: 'DuckLake', img: 'ducklake', kind: 'ducklake' },
  };

  const servers = {
    mac: { name: 'On this Mac', stops: [] },
    direct: { name: 'Somewhere this Mac can reach', stops: [] },
    bastion: { name: 'Behind an SSH bastion', stops: ['Bastion'] },
    bastions: { name: 'Behind two bastions', stops: ['Bastion', 'Bastion'] },
    proxy: { name: 'Behind a proxy', stops: ['Proxy'] },
    kubernetes: { name: 'In Kubernetes', stops: ['kubectl'] },
    ssm: { name: 'In AWS, by Session Manager', stops: ['Session Manager'] },
    cloudsql: { name: 'In Google Cloud SQL', stops: ['cloud-sql-proxy'], only: ['postgresql', 'mysql'] },
  };
  const logins = {
    password: { name: 'A password' },
    aws: { name: 'My AWS login', not: ['mac', 'cloudsql', 'kubernetes'] },
    azure: { name: 'My Azure login', only: ['postgresql', 'mysql'], not: ['mac', 'cloudsql', 'kubernetes', 'ssm'] },
    google: { name: 'My Google login', only: ['postgresql', 'mysql'], not: ['mac', 'kubernetes', 'ssm'] },
  };
  const stores = {
    here: { name: 'On this Mac' }, s3: { name: 'Amazon S3, or its like' }, r2: { name: 'Cloudflare R2' },
    google: { name: 'Google Cloud Storage' }, azure: { name: 'Azure' }, web: { name: 'On the web' },
  };
  const catalogs = { postgres: { name: 'PostgreSQL' }, duckdb: { name: 'A DuckDB file' }, sqlite: { name: 'A SQLite file' } };
  const tursos = { cloud: { name: 'At turso.tech' }, own: { name: 'A libSQL server of my own' } };

  // The second and third questions, for the database picked.
  const asks = db => ({
    server: [['Where is it?', servers], ['How do you sign in?', logins]],
    sqlite: [], turso: [['Where is it?', tursos]], duckdb: [['Where is the file?', stores]],
    ducklake: [['What lists its tables?', catalogs], ['Where are its files?', stores]],
  })[engines[db].kind];
  const allowed = (choice, db, before) => (!choice.only || choice.only.includes(db)) && !(choice.not || []).includes(before);

  const storeKeys = {
    here: { ready: [], rows: [], trips: [] },
    s3: {
      ready: ['An access key that may read the bucket, or an AWS profile in `~/.aws`'],
      rows: [['Files in a store', 'S3'], ['Sign in with', 'Key, or AWS profile. Public if anyone may read it'], ['Region', 'The bucket’s', 'eu-west-1'], ['Endpoint', 'Only for a store that isn’t Amazon’s, such as MinIO', 'http://127.0.0.1:9000']],
      trips: ['A bucket is in one region. The wrong one looks just like a wrong key.', 'An SSO profile has to be signed in: run `aws sso login --profile` and its name.'],
    },
    r2: {
      ready: ['An R2 API token’s access key and secret', 'The ID of the Cloudflare account the bucket is in'],
      rows: [['Files in a store', 'Cloudflare R2'], ['Account ID', 'From the R2 page in Cloudflare'], ['Key ID and Secret', 'The S3 pair shown when the token was made, not the token itself']],
      trips: ['Cloudflare shows the secret once. If it’s lost, make another token.'],
    },
    google: {
      ready: ['An HMAC key: in the Google Cloud console, Cloud Storage, Settings, Interoperability'],
      rows: [['Files in a store', 'Google Cloud'], ['Sign in with', 'Key. A Token works too, but lasts about an hour'], ['Key ID and Secret', 'The HMAC key’s two halves']],
      trips: ['A service account’s JSON file isn’t an HMAC key, and won’t work here.'],
    },
    azure: {
      ready: ['The storage account’s name', 'One of its access keys, or `az login` done on this Mac'],
      rows: [['Files in a store', 'Azure'], ['Sign in with', 'Key, Connection string, Service principal, az login, Token or Public'], ['Storage account', 'Its name alone', 'shopfiles']],
      trips: ['With az login, being the account’s owner isn’t enough: you also need the Storage Blob Data Reader role.'],
    },
    web: {
      ready: ['The file’s https address', 'A token, only if the site asks for one'],
      rows: [['Files in a store', 'Web, if it needs a token. No key if anyone may read it'], ['Address', 'The token is sent with what is under this address, and nowhere else', 'https://files.example.com/shop/']],
      trips: ['The address has to be the file itself, not a page with a link to it.'],
    },
  };

  const server = (db, where, login) => {
    const e = engines[db], pg = db === 'postgresql', ready = [], trips = [];
    const cloudHost = { aws: 'shop.abc123.eu-west-1.rds.amazonaws.com', azure: `shop.${pg ? 'postgres' : 'mysql'}.database.azure.com` }[login];
    let host = cloudHost || 'db.example.com', hostSay = 'Its name or address', way = [], encryption = ['Verify the server', 'It’s picked for you. Required encrypts without checking who answers'];

    if (where === 'mac') {
      host = 'localhost'; hostSay = 'Or the folder its socket is in, such as `/tmp`'; encryption = ['Off', 'It’s picked for you: nothing leaves this Mac'];
      if (!pg) hostSay = 'Or its socket’s path, such as `/tmp/mysql.sock`';
      trips.push('For a database in Docker, use the port it’s published on, the first number in `5433:' + e.port + '`, not the one inside.');
    }
    if (where === 'direct') trips.push('If nothing answers in time, it’s nearly always a firewall. Ask for this Mac’s address to be let in, or turn the VPN on.');
    if (where === 'bastion' || where === 'bastions') {
      host = cloudHost || 'db.internal'; hostSay = 'As the bastion sees it. `localhost` means the bastion itself';
      ready.push('The bastion’s host, and your user on it', 'A key it knows, in ssh-agent or a file, or a password');
      way = [['Reach it', 'SSH bastion'], ['Bastion', 'Its host. The port is 22 unless you were told another', 'bastion.example.com'], ['SSH user', 'Yours on the bastion, not the database’s', 'ana'], ['Sign in with', 'ssh-agent, Key file or Password']];
      trips.push('Choose the private key, not the `.pub` file beside it.', 'The first time, you’re shown the bastion’s fingerprint. Check it with whoever runs it, then trust it.', 'A bastion that also asks for a code won’t work. Use a key it lets in without one.');
      if (where === 'bastions') { way.push(['Reach it through another bastion', 'Tick it, then fill in the first one you reach'], ['First bastion', 'The one this Mac can see', 'gate.example.com']); trips.push('Both are signed in to with the same key.', 'The bastion’s own host is then as the first one sees it.'); }
    }
    if (where === 'proxy') {
      host = cloudHost || 'db.internal'; hostSay = 'As the proxy sees it';
      ready.push('The proxy’s host and port, and whether it’s SOCKS 5 or HTTP');
      way = [['Reach it', 'Proxy, then SOCKS 5 or HTTP'], ['Proxy', 'Usually port 1080 for SOCKS 5 and 3128 for HTTP', 'proxy.example.com'], ['Proxy user', 'Only if it asks for one']];
      trips.push('Many HTTP proxies let only port 443 through. If yours does, ask for port ' + e.port + ' to be allowed.');
    }
    if (where === 'kubernetes') {
      host = 'shop-db'; hostSay = 'The service’s name, or `pod/` and a pod’s'; encryption = ['Off', 'It’s picked for you: kubectl encrypts the way there'];
      ready.push('`kubectl` on this Mac, already signed in to the cluster', 'Permission to port-forward in that namespace');
      way = [['Reach it', 'Kubernetes'], ['Context', 'Pick it from the list. The current one is filled in', 'prod-eu'], ['Namespace', 'Pick it, or type it if your login may not list them. Empty for the context’s own', 'shop']];
      trips.push('Try `kubectl get service -n shop` first. If that fails in a terminal, it fails here for the same reason.', 'If the service has no pods behind it, there’s nothing to forward to. Use `pod/` and a name.');
    }
    if (where === 'ssm') {
      host = cloudHost || 'shop.abc123.eu-west-1.rds.amazonaws.com'; hostSay = 'As the instance sees it, such as the RDS endpoint';
      ready.push('The `aws` command and its Session Manager plugin', 'An EC2 instance that Session Manager manages and that reaches the database', 'Permission to start a session on it');
      way = [['Reach it', 'AWS SSM'], ['Instance', 'Its ID, not its name', 'i-0123456789abcdef0'], ['AWS profile', 'Empty for the usual one', 'work'], ['Region', 'Empty for the profile’s', 'eu-west-1']];
      trips.push('The database’s security group has to let the instance in. Your Mac’s address doesn’t matter.', 'The plugin is a separate install. The `aws` command alone isn’t enough.');
    }
    if (where === 'cloudsql') {
      host = 'my-project:europe-west1:shop'; hostSay = 'The instance’s connection name, from its page in the console'; encryption = ['Off', 'It’s picked for you: the proxy encrypts all of it'];
      ready.push('`cloud-sql-proxy` on this Mac', '`gcloud auth login` done, as someone with the Cloud SQL Client role');
      way = [['Reach it', 'Cloud SQL'], ['Use its private address', 'Tick it only if the instance has no public one']];
      trips.push('The host is the connection name, with two colons in it, not an IP address.', 'A private address is reached only from inside its network, so you need a VPN to it.');
    }

    let user = 'reporting', userSay = 'The database’s own user', signs = [['Password', 'Kept on this Mac once the server accepts it. Untick Remember it to be asked each time']];
    if (login === 'password') { ready.unshift(where === 'mac' ? 'The database’s name and user, and its password if it has one' : 'The database’s host, name, user and password'); }
    if (login === 'aws') {
      ready.unshift('An AWS profile in `~/.aws` that may `rds-db:connect` as that user', 'IAM authentication turned on for the database');
      user = 'reporting'; userSay = pg ? 'A user in the database that has been granted `rds_iam`' : 'A user in the database made with AWSAuthenticationPlugin';
      signs = [['Sign in with', 'AWS'], ['AWS profile', 'Its name in `~/.aws`', 'work'], ['Region', 'Empty: the address says it']];
      encryption = ['Verify the server', 'Under Certificates… add Amazon’s `global-bundle.pem`. Or pick Required'];
      trips.push('Use the database’s own Amazon address. A name of your own that points at it is refused.');
    }
    if (login === 'azure') {
      ready.unshift('`az login` done on this Mac', 'Your Microsoft Entra user added to the database');
      user = 'ana@example.com'; userSay = 'Your name in Microsoft Entra, spelled the same';
      signs = [['Sign in with', 'Azure'], ['Tenant', 'Only if it isn’t your usual one']];
      trips.push('Being an admin in Azure doesn’t make you a user in the database. Someone has to add you there.');
    }
    if (login === 'google') {
      ready.unshift(where === 'cloudsql' ? 'IAM authentication turned on for the instance' : '`gcloud auth login` done on this Mac, and IAM authentication turned on for the instance', 'Your Google account added to it as an IAM user');
      user = pg ? 'ana@example.com' : 'ana'; userSay = pg ? 'Your whole email' : 'What comes before the @ in your email';
      signs = [['Sign in with', 'Google']];
    }
    if (where === 'cloudsql' && login === 'google') trips.push('You also need the Cloud SQL Instance User role, beside Cloud SQL Client.');
    if (login !== 'password') trips.push('Signing in this way hasn’t been tried on every cloud yet. If yours doesn’t work, please tell us.');

    const plain = login === 'password' && where !== 'cloudsql' && where !== 'kubernetes';
    return {
      ready, trips, stops: servers[where].stops,
      open: plain ? ['Paste its URL under Paste a URL, and the parts are read from it. Or press Fill it in and type them:', `${e.url}://${user}@${host}:${e.port}/shop`] : ['Press Fill it in, and type:'],
      groups: [['The database', [['Host', hostSay, host], ['Port', 'Usually this one', String(e.port)], ['Database', pg ? 'The one to open. Empty opens postgres, and lists the others' : 'The one to open', 'shop'], ['User', userSay, user]]],
        ...(way.length ? [['The way there', way]] : []), ['Signing in', signs], ['Encryption', [encryption]]],
    };
  };

  const recipe = (db, a, b) => {
    const kind = engines[db].kind;
    if (kind === 'server') return server(db, a, b);
    if (kind === 'sqlite') return {
      ready: ['The file, on this Mac'], stops: [], open: ['Choose the file, or type where it is:', '~/data/shop.sqlite'], groups: [],
      trips: ['The file has to be on this Mac. Download a copy of one that’s elsewhere.', 'If an app made it, look for the file itself, often ending in .db, .sqlite or .sqlite3.', 'To start a new one, type where it should go and tick Make a new one. A mistyped path never makes one by itself.'],
    };
    if (kind === 'turso') return a === 'own' ? {
      ready: ['Your server’s address', 'A token, if it asks for one'], stops: [], open: ['Paste its address:', 'http://127.0.0.1:8080'],
      groups: [['Signing in', [['Auth token', 'Empty if your server needs none']]]],
      trips: ['Over plain `http` the token and all you read can be seen on the way. Use `https` anywhere but this Mac.'],
    } : {
      ready: ['The database’s URL', 'A token for it. Both are on its page at turso.tech'], stops: [], open: ['Paste its URL:', 'libsql://shop-acme.turso.io'],
      groups: [['Signing in', [['Auth token', 'From its page, or `turso db tokens create shop`']]]],
      trips: ['A token belongs to a database. One made for another is turned down.', 'Tokens can run out. If it worked yesterday, make a new one.', 'To look around safely, make a read-only token. You’re told which kind you gave.'],
    };
    const keys = kind === 'duckdb' ? storeKeys[a] : storeKeys[b];
    const asGroup = keys.rows.length ? [['Its files', keys.rows]] : [];
    if (kind === 'duckdb') {
      const at = { here: '~/data/shop.duckdb', s3: 's3://bucket/shop.duckdb', r2: 'r2://bucket/shop.duckdb', google: 'gs://bucket/shop.duckdb', azure: 'az://container/shop.duckdb', web: 'https://files.example.com/shop.duckdb' }[a];
      return {
        ready: [a === 'here' ? 'The file, on this Mac' : 'Where the file is', ...keys.ready], stops: a === 'here' || a === 'web' ? [] : ['Your keys'],
        open: [a === 'here' ? 'Choose the file, or type where it is:' : 'Type where it is:', at], groups: asGroup,
        trips: [a === 'here' ? 'One app at a time can have a DuckDB file open. Close it in the other one, such as a notebook, first.' : 'It’s opened to read only. DuckDB can’t change a file that isn’t on this Mac.', ...keys.trips],
      };
    }
    const catalog = {
      postgres: ['The PostgreSQL that lists the lake: its host, database, user and password', [['Catalog', 'PostgreSQL'], ['Host, Port, Database, User', 'As for any PostgreSQL'], ['Schema of the catalog', 'Only if it isn’t `public`']], 'ducklake:postgres:host=db.example.com dbname=lake'],
      duckdb: ['The catalog’s file, on this Mac', [['Catalog', 'A DuckDB file'], ['The catalog’s file', 'Choose it', '~/lakes/shop.ducklake']], 'ducklake:~/lakes/shop.ducklake'],
      sqlite: ['The catalog’s file, on this Mac', [['Catalog', 'An SQLite file'], ['The catalog’s file', 'Choose it', '~/lakes/shop.sqlite']], 'ducklake:sqlite:~/lakes/shop.sqlite'],
    }[a];
    return {
      ready: [catalog[0], ...keys.ready], stops: b === 'here' ? [] : ['Your keys'],
      open: ['Paste its address, the part after ATTACH. Or press Fill it in:', catalog[2]], groups: [['What lists it', catalog[1]], ...asGroup],
      trips: [a === 'postgres' ? 'The catalog’s PostgreSQL has to be one this Mac reaches by itself. There’s no SSH bastion for a lake yet.' : a === 'duckdb' ? 'One app at a time can open a catalog that is a DuckDB file. For a team, keep it in PostgreSQL.' : 'A SQLite catalog is for a few apps on one Mac. For a team, keep it in PostgreSQL.',
        'You don’t say where the files are: the catalog knows. You only say how to sign in to them.', ...keys.trips],
    };
  };

  // The app's form as it looks for that case, each line with what to know about it beside.
  const drawn = (db, a, b, r) => {
    const e = engines[db], kind = e.kind, told = {};
    r.groups.forEach(([group, rows]) => rows.forEach(([field, say, example]) => { told[`${group}/${field}`] = [say, example]; }));
    const say = key => (told[key] || [])[0], example = key => (told[key] || [])[1] || '';
    const lines = [];
    const line = (parts, note) => lines.push([parts, note]);
    const box = (label, value = '', { aside, wide = 1, ghost, secret } = {}) => {
      const field = make('span', ghost ? 'box ghost' : 'box', secret ? '••••••••' : value || ghost || ' ');
      const said = make('span', 'label', label, aside ? make('i', '', ` · ${aside}`) : null);
      const all = make('span', 'field', said, field); all.style.flexGrow = wide; return all;
    };
    const seg = (label, choices, on, beside) => make('span', beside ? 'field flat' : 'field', label ? make('span', 'label', label) : null, make('span', 'seg', ...choices.map(c => make('span', c === on ? 'on' : '', c))));
    const tick = (label, on) => make('span', on ? 'tick on' : 'tick', label);
    const head = (title, aside) => make('span', 'headed', make('b', '', title), ' ', make('i', '', aside));
    const save = () => { const name = box('Connection', '', { ghost: 'shop' }); name.classList.add('saves'); line([name, make('span', 'drop', 'development')], 'What to call it, and which environment this is: development, staging or production.'); };

    const encryption = (on, note) => line([seg('Encryption', ['Off', 'Required', 'Verify the server'], on, true), make('span', 'link', 'Certificates…')], note);
    const store = (at, title, aside) => {
      const names = { here: 'No key', s3: 'S3', r2: 'Cloudflare R2', google: 'Google Cloud', azure: 'Azure', web: 'Web' }, of = f => `Its files/${f}`;
      line([make('hr')]); line([head(title, aside)]);
      line([seg('', Object.values(names), names[at])], at === 'here' ? 'Files on this Mac need none.' : at === 'web' ? say(of('Files in a store')) : null);
      if (at === 's3') { line([seg('', ['Key', 'AWS profile', 'Public'], 'Key')], 'AWS profile uses one of yours in `~/.aws`. Public is for a bucket anyone may read.'); line([box('Key ID', 'AKIAEXAMPLE'), box('Secret', '', { secret: true })]); line([box('Region', example(of('Region'))), box('Endpoint', '', { aside: 'if not Amazon’s' })], 'Region is the bucket’s. An endpoint is only for a store that isn’t Amazon’s, such as `http://127.0.0.1:9000` for MinIO.'); }
      if (at === 'r2') { line([box('Key ID', 'a1b2c3'), box('Secret', '', { secret: true })], say(of('Key ID and Secret'))); line([box('Account ID', '0f1e2d3c')], say(of('Account ID'))); }
      if (at === 'google') { line([seg('', ['Key', 'Token'], 'Key')], 'A Token works too, but lasts about an hour.'); line([box('Key ID', 'GOOGEXAMPLE'), box('Secret', '', { secret: true })], say(of('Key ID and Secret'))); }
      if (at === 'azure') { line([seg('', ['Key', 'Connection string', 'Service principal', 'az login', 'Token', 'Public'], 'Key')], 'az login uses whoever is signed in on this Mac.'); line([box('Storage account', example(of('Storage account'))), box('Account key', '', { secret: true })], 'The account’s name alone, without the rest of its address.'); }
      if (at === 'web') { line([box('Address', example(of('Address'))), box('Token', '', { secret: true })], say(of('Address')) + '.'); }
    };

    if (kind === 'server') {
      const d = 'The database/', w = 'The way there/', i = 'Signing in/', google = db !== 'mariadb';
      const via = { mac: 'Directly', direct: 'Directly', bastion: 'SSH bastion', bastions: 'SSH bastion', proxy: 'Proxy', kubernetes: 'Kubernetes', ssm: 'AWS SSM', cloudsql: 'Cloud SQL' }[a];
      const aside = { proxy: 'as the proxy sees it', kubernetes: 'a service’s name, or pod/ and a pod’s', ssm: 'as the instance sees it', cloudsql: 'project:region:instance' }[a] || 'or a socket’s path';
      line([box('Host', example(d + 'Host'), { aside, wide: 3 }), box('Port', example(d + 'Port'))], say(d + 'Host') + '.');
      line([box('Database', example(d + 'Database')), box('User', example(d + 'User'))], say(d + 'User') + '.');
      const signs = { password: 'Password', aws: 'AWS', azure: 'Azure', google: 'Google' };
      line([seg('Sign in with', google ? Object.values(signs) : ['Password', 'AWS'], signs[b])]);
      if (b === 'password') line([box('Password', '', { secret: true }), tick('Remember it on this Mac', true)], 'Kept once the server accepts it. Untick it to be asked each time.');
      if (b === 'aws') line([box('AWS profile', 'work'), box('Region', '', { ghost: 'eu-west-1' })], 'The profile’s name in `~/.aws`. Leave Region empty: the address says it.');
      if (b === 'azure') line([box('Tenant', '', { aside: 'if it isn’t the usual one', ghost: 'The usual one' })], 'Leave it empty unless you were told otherwise.');
      const [[on, why]] = r.groups.at(-1)[1]; encryption(on, why + '.');
      line([make('hr')]);
      line([seg('Reach it', ['Directly', 'SSH bastion', 'Proxy', 'Kubernetes', 'AWS SSM', ...(google ? ['Cloud SQL'] : [])], via)]);
      if (via === 'SSH bastion') {
        line([box('Bastion', 'bastion.example.com', { wide: 3 }), box('Port', '22')], 'The one next to the database. Its port is 22 unless you were told another.');
        line([box('SSH user', 'ana')], say(w + 'SSH user') + '.');
        line([seg('Sign in with', ['ssh-agent', 'Key file…', 'Password'], 'ssh-agent')], 'If you don’t know what ssh-agent is, pick Key file and choose the key you were given.');
        line([tick('Reach it through another bastion, with the same key', a === 'bastions')]);
        if (a === 'bastions') line([box('First bastion', 'gate.example.com', { wide: 2 }), box('Port', '22'), box('SSH user', 'ana')], 'The one this Mac can see.');
      }
      if (a === 'proxy') { line([seg('', ['SOCKS 5', 'HTTP'], 'SOCKS 5')], 'Whoever runs it knows which.'); line([box('Proxy', 'proxy.example.com', { wide: 3 }), box('Port', '1080')], 'Usually 1080 for SOCKS 5, and 3128 for HTTP.'); line([box('Proxy user'), box('Proxy password')], 'Only if it asks for them.'); }
      if (a === 'kubernetes') line([box('Context', example(w + 'Context')), box('Namespace', example(w + 'Namespace'))], 'As in your kubeconfig. Leave them empty for the current ones.');
      if (a === 'ssm') { line([box('Instance', example(w + 'Instance'))], say(w + 'Instance') + '.'); line([box('AWS profile', 'work'), box('Region', 'eu-west-1')], 'Leave them empty for your usual ones.'); }
      if (a === 'cloudsql') line([tick('Use its private address')], 'Only if the instance has no public one.');
    }
    if (kind === 'sqlite') { line([box('Database file', r.open[1], { wide: 4 }), make('span', 'push', 'Choose…')], 'Choose it, or drop it on the window.'); line([tick('Make a new one if there’s none there yet')], 'Tick it only to start an empty one.'); }
    if (kind === 'turso') line([box('Database URL', r.open[1])], a === 'own' ? 'Your server’s address.' : 'From the database’s page at turso.tech.'), line([box('Auth token', '', { secret: true, wide: 3 }), tick('Remember it', true)], say('Signing in/Auth token') + '.');
    if (kind === 'duckdb') { line([box('Database file', r.open[1], { wide: 4 }), make('span', 'push', 'Choose…')], a === 'here' ? 'Choose it, or type where it is.' : 'Type its whole address.'); if (a === 'here') line([tick('Make a new one if there’s none there yet')], 'Tick it only to start an empty one.'); store(a, 'Files in a store', 'The database itself, or files its queries read'); }
    if (kind === 'ducklake') {
      line([head('Catalog', 'What lists the lake’s tables')]);
      line([seg('', ['PostgreSQL', 'A DuckDB file', 'An SQLite file'], { postgres: 'PostgreSQL', duckdb: 'A DuckDB file', sqlite: 'An SQLite file' }[a])]);
      if (a === 'postgres') {
        line([box('Host', 'db.example.com', { aside: 'or a socket’s path', wide: 3 }), box('Port', '5432')], 'Of the PostgreSQL that lists the lake.');
        line([box('Database', 'lake'), box('User', 'reporting')]);
        line([box('Password', '', { secret: true }), tick('Remember it on this Mac', true)]);
        encryption('Verify the server', 'It’s picked for you.');
        line([box('Schema of the catalog', '', { aside: 'if not public', ghost: 'public' })], 'Usually left empty.');
      } else line([box('The catalog’s file', example('What lists it/The catalog’s file'), { wide: 4 }), make('span', 'push', 'Choose…')], 'It lists the tables. The rows are in files of their own.');
      store(b, 'Files', 'Where the lake’s rows are kept');
    }
    save();
    const tabs = { server: ['Paste a URL', 'Fill it in'], ducklake: ['Paste an address', 'Fill it in'] }[kind];
    const chosen = make('div', 'engines', ...Object.values(engines).map(x => { const img = make('img'); img.src = `img/engines.svg?plain#${x.img}`; img.alt = ''; img.width = img.height = 22; return make('span', x === e ? 'on' : '', img, x.name); }));
    const top = make('div', 'fl', make('div', 'cell first', chosen, tabs ? make('div', 'tabs', make('span', '', tabs[0]), make('span', 'on', tabs[1])) : null), make('p', 'aside', ...(tabs && r.open[1] ? words(`In a hurry? Under ${tabs[0]}, one line fills in most of it: \`${r.open[1]}\``) : [])));
    const foot = make('div', 'fl', make('div', 'cell last', make('span', 'quiet', kind === 'ducklake' ? 'Saved once the lake opens.' : kind === 'server' || kind === 'turso' ? 'Saved once the server accepts it.' : 'Saved once it opens.'), make('span', 'push', 'Test'), make('span', 'push go', 'Connect')), make('p', 'aside', 'Test tries it and keeps nothing.'));
    return make('div', 'form', top, ...lines.map(([parts, note]) => make('div', 'fl', make('div', 'cell', ...parts), make('p', 'aside', ...(note ? words(note) : [])))), foot);
  };

  // The lines the app ticks off as it connects, in its words (connect/steps.rs).
  const steps = (db, a, b, r) => {
    const kind = engines[db].kind;
    if (kind === 'ducklake') return [`Opened ${{ postgres: 'the catalog in PostgreSQL' }[a] || 'the catalog’s file'}`, 'Reached its files'];
    if (kind === 'sqlite' || kind === 'duckdb') return [`Opened ${r.open[1]}`];
    if (kind === 'turso') return ['Reached the server', a === 'own' ? 'Signed in' : 'Encrypted, and signed in', 'Read what’s inside'];
    const host = r.groups[0][1][0][2], user = r.groups[0][1][3][2];
    const way = { bastion: 'Signed in to the bastion bastion.example.com', bastions: 'Signed in to the bastion bastion.example.com', proxy: 'Reached the proxy proxy.example.com', kubernetes: 'Started kubectl', ssm: 'Started aws', cloudsql: 'Started cloud-sql-proxy' }[a];
    const encrypted = { mac: 'Not encrypted: TLS is off', kubernetes: 'Encrypted on the way by kubectl', cloudsql: 'Encrypted on the way by cloud-sql-proxy' }[a] || 'Encrypted with TLSv1.3';
    return [b === 'password' ? null : `Got a login from ${{ aws: 'AWS', azure: 'Azure', google: 'Google' }[b]}`, way, `Reached ${host}${a === 'cloudsql' ? '' : ':' + engines[db].port}`, encrypted, `Signed in as ${user}`, 'Read what’s inside'].filter(Boolean);
  };

  // What was picked is the address's, so that it can be sent to somebody.
  const pick = [];
  const from = text => {
    const parts = text.replace('#', '').split('/');
    pick[0] = Object.hasOwn(engines, parts[0]) ? parts[0] : 'postgresql';
    settle(parts.slice(1));
  };
  const settle = wanted => {
    pick.length = 1;
    asks(pick[0]).forEach(([, choices], i) => {
      const open = Object.keys(choices).filter(k => allowed(choices[k], pick[0], pick[1]));
      const usual = choices === servers ? 'direct' : open[0];
      pick.push(open.includes(wanted[i]) ? wanted[i] : usual);
    });
  };

  const chips = (label, choices, at) => {
    const group = make('div', 'pick small'); group.setAttribute('role', 'group'); group.setAttribute('aria-label', label);
    Object.keys(choices).filter(k => allowed(choices[k], pick[0], at === 2 ? pick[1] : null)).forEach(k => {
      const b = make('button', '', choices[k].name); b.type = 'button'; b.dataset.k = `${at}/${k}`; b.setAttribute('aria-pressed', String(pick[at] === k));
      b.onclick = () => { pick[at] = k; settle(pick.slice(1)); draw(true); $(`[data-k="${at}/${k}"]`).focus(); };
      group.append(b);
    });
    return make('div', 'ask', make('h3', '', label), group);
  };
  const list = (title, items, cls) => items.length ? make('div', cls, make('h3', '', title), make('ul', '', ...items.map(i => make('li', '', ...words(i))))) : null;

  const draw = asked => {
    document.querySelectorAll('[data-db]').forEach(b => b.setAttribute('aria-pressed', String(b.dataset.db === pick[0])));
    $('[data-asks]').replaceChildren(...asks(pick[0]).map(([label, choices], i) => chips(label, choices, i + 1)));
    const r = recipe(...pick), e = engines[pick[0]];
    const stops = ['Your Mac', ...r.stops].map((s, i) => make('span', i ? 'stop mid' : 'stop', s));
    const img = make('img'); img.src = `img/engines.svg?plain#${e.img}`; img.alt = ''; img.width = img.height = 40;
    stops.push(make('span', 'stop end', img, e.name));
    const line = stops.flatMap((s, i) => i ? [make('i', 'wire'), s] : [s]); line.forEach((s, i) => s.style.setProperty('--n', i));
    $('[data-line]').replaceChildren(...line);
    const tried = make('div', 'tried', ...steps(pick[0], pick[1], pick[2], r).map(t => make('span', '', t)));
    const newer = { postgresql: 'PostgreSQL 14 or newer', mysql: 'MySQL 8.0 or newer', mariadb: 'MariaDB 10.6 or newer' }[pick[0]];
    $('[data-steps]').replaceChildren(
      make('li', '', make('h3', '', 'Have these beside you'), make('ul', 'have', ...[...r.ready, newer].filter(Boolean).map(i => make('li', '', ...words(i))))),
      make('li', '', make('h3', '', 'Fill in the form'), make('p', '', 'It’s there the first time you open Sequelizer. After that, press New connection, or ', make('kbd', '', '⌥'), make('kbd', '', '⌘'), make('kbd', '', 'N'), '. Yours will look like this, with your own names in it:'), drawn(pick[0], pick[1], pick[2], r)),
      make('li', '', make('h3', '', 'Press Connect'), make('div', 'both', make('div', '', make('p', '', 'Each step is ticked off as it’s done. Then your tables open.'), tried), list('If it doesn’t', r.trips, 'trips'))));
    if (asked) { history.replaceState(null, '', '#' + pick.join('/')); $('[data-now]').textContent = `Steps for ${e.name} shown below.`; }
  };

  document.querySelectorAll('[data-db]').forEach(b => { b.onclick = () => { pick[0] = b.dataset.db; settle(pick.slice(1)); draw(true); }; });
  addEventListener('hashchange', () => { if (Object.hasOwn(engines, location.hash.slice(1).split('/')[0])) { from(location.hash); draw(); } });
  from(location.hash); draw();
  $('[data-picker]').hidden = false;

  const copy = $('[data-copy]');
  copy.onclick = async () => {
    const at = location.href.split('#')[0] + '#' + pick.join('/');
    try { await navigator.clipboard.writeText(at); copy.textContent = 'Copied'; } catch { copy.textContent = at; }
    setTimeout(() => { copy.textContent = 'Copy a link to these steps'; }, 2500);
  };

  // What it said, looked for by its words.
  const find = $('[data-find]'), said = [...document.querySelectorAll('[data-said-list] details')], none = $('[data-none]');
  find.oninput = () => {
    const wanted = find.value.toLowerCase().replaceAll("'", '’').split(/\s+/).filter(Boolean);
    said.forEach(d => { const text = `${d.textContent} ${d.dataset.also || ''}`.toLowerCase(); d.hidden = !wanted.every(w => text.includes(w)); });
    none.hidden = said.some(d => !d.hidden);
  };
}
