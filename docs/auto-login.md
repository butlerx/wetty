# Automatic Login

WeTTY can open a terminal without asking for a username or password. Choose what fits:

- **Fill in the username:** open `http://yourserver:3000/ssh/<username>`. The visitor is asked only for the password.
- **Sign in with a key:** set `--ssh-key` or `ssh.key`, and `--ssh-user` or `ssh.user`.
- **Sign in with one password for everyone:** set `ssh.pass` and `ssh.user` in the configuration file.
- **Use the account a visitor already signed in to:** see [Signing In Through a Proxy](./proxy-auth.md).

With `ssh.key` or `ssh.pass`, anyone who can open the page gets a terminal. Put sign-in in front of it: see
[Terminal Backends and Authentication](./backends.md).

## Passwords in the URL

WeTTY ignores `?pass=<password>`: the visitor is asked for the password instead. Older versions accepted it, but a
password in a URL ends up in browser history, proxy logs and bookmarks. Remove it from saved links and change any
password that was used this way.
