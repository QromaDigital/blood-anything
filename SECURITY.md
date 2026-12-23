# Security

Report a vulnerability privately with
[Report a vulnerability](https://github.com/QromaDigital/blood-anything/security/advisories/new), not in
a public issue. Say what you found, how to reproduce it, and which version and platform you used.
Fixes go into the latest version only.

blood-anything runs your code on purpose: `record`, `diff`, `app record` and `app replay` execute the
original and the port to compare them. Running them on a repository you do not trust is like running
that repository yourself, and is not a vulnerability. A passing gate means that no difference was
found on the inputs tried. It is not a sandbox.

If the problem is also in [rust-anything](https://github.com/erkamyaman/rust-anything), which this
tool is a fork of, please tell that project too.
