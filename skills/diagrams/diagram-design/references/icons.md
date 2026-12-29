# Generic icons

49 outline icons for things that turn up in system diagrams. Most diagrams need none: a labelled box says more. Use one where it saves the reader a word, at one size throughout, and always beside a text label.

They come from Tabler Icons (<https://github.com/tabler/tabler-icons>), tag `v3.63.0`, commit `494c26da296605baa5758c1d825faef6f49392ab`, under the MIT licence in [`LICENSE-tabler`](../LICENSE-tabler). The path data is that tag's; the wrapping and the names in the first column are this skill's. A figure that uses one carries a copy of part of that work: keep a line such as `<!-- icon paths: Tabler Icons, MIT, Copyright (c) 2020-2026 Paweł Kuna -->` in the file, and give the licence text with it where you distribute it.

There is no company or product logo here. Logos belong to their owners, whatever the licence of the file that draws one. Write the product's name.

## Use

Copy the paths into a group. `x` and `y` place the top left corner of a 24 by 24 icon, and `scale(0.75)` makes it 18:

```svg
<g transform="translate(120,80)" fill="none" stroke="#4f5d75" stroke-width="1.5"
   stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
  <path d="M3 12a9 9 0 1 0 18 0"/>
</g>
```

## Paths

Each line is one icon: name, what it stands for, Tabler's own name, then the `d` of each `<path>`, separated by `|`.

```text
laptop -- User laptop or workstation -- device-laptop
  M3 19l18 0 | M5 7a1 1 0 0 1 1 -1h12a1 1 0 0 1 1 1v8a1 1 0 0 1 -1 1h-12a1 1 0 0 1 -1 -1l0 -8
phone -- Mobile phone or tablet client -- device-mobile
  M6 5a2 2 0 0 1 2 -2h8a2 2 0 0 1 2 2v14a2 2 0 0 1 -2 2h-8a2 2 0 0 1 -2 -2v-14 | M11 4h2 | M12 17v.01
desktop -- Desktop computer -- device-desktop
  M3 5a1 1 0 0 1 1 -1h16a1 1 0 0 1 1 1v10a1 1 0 0 1 -1 1h-16a1 1 0 0 1 -1 -1v-10 | M7 20h10 | M9 16v4 | M15 16v4
server -- Physical server or VM host -- server
  M3 7a3 3 0 0 1 3 -3h12a3 3 0 0 1 3 3v2a3 3 0 0 1 -3 3h-12a3 3 0 0 1 -3 -3v-2 | M3 15a3 3 0 0 1 3 -3h12a3 3 0 0 1 3 3v2a3 3 0 0 1 -3 3h-12a3 3 0 0 1 -3 -3l0 -2 | M7 8l0 .01 | M7 16l0 .01
container -- Container image or running instance -- package
  M12 3l8 4.5l0 9l-8 4.5l-8 -4.5l0 -9l8 -4.5 | M12 12l8 -4.5 | M12 12l0 9 | M12 12l-8 -4.5 | M16 5.25l-8 4.5
vm -- Virtual machine -- cube
  M21 16.008v-8.018a1.98 1.98 0 0 0 -1 -1.717l-7 -4.008a2.016 2.016 0 0 0 -2 0l-7 4.008c-.619 .355 -1 1.01 -1 1.718v8.018c0 .709 .381 1.363 1 1.717l7 4.008a2.016 2.016 0 0 0 2 0l7 -4.008c.619 -.355 1 -1.01 1 -1.718 | M12 22v-10 | M12 12l8.73 -5.04 | M3.27 6.96l8.73 5.04
user -- End user or single actor -- user
  M8 7a4 4 0 1 0 8 0a4 4 0 0 0 -8 0 | M6 21v-2a4 4 0 0 1 4 -4h4a4 4 0 0 1 4 4v2
users -- Group / cohort / team -- users
  M5 7a4 4 0 1 0 8 0a4 4 0 1 0 -8 0 | M3 21v-2a4 4 0 0 1 4 -4h4a4 4 0 0 1 4 4v2 | M16 3.13a4 4 0 0 1 0 7.75 | M21 21v-2a4 4 0 0 0 -3 -3.85
admin -- Privileged user / admin -- user-shield
  M6 21v-2a4 4 0 0 1 4 -4h2 | M22 16c0 4 -2.5 6 -3.5 6s-3.5 -2 -3.5 -6c1 0 2.5 -.5 3.5 -1.5c1 1 2.5 1.5 3.5 1.5 | M8 7a4 4 0 1 0 8 0a4 4 0 0 0 -8 0
robot -- Bot, agent, or automated process -- robot
  M6 6a2 2 0 0 1 2 -2h8a2 2 0 0 1 2 2v4a2 2 0 0 1 -2 2h-8a2 2 0 0 1 -2 -2l0 -4 | M12 2v2 | M9 12v9 | M15 12v9 | M5 16l4 -2 | M15 14l4 2 | M9 18h6 | M10 8v.01 | M14 8v.01
cloud -- Cloud provider or boundary -- cloud
  M6.657 18c-2.572 0 -4.657 -2.007 -4.657 -4.483c0 -2.475 2.085 -4.482 4.657 -4.482c.393 -1.762 1.794 -3.2 3.675 -3.773c1.88 -.572 3.956 -.193 5.444 1c1.488 1.19 2.162 3.007 1.77 4.769h.99c1.913 0 3.464 1.56 3.464 3.486c0 1.927 -1.551 3.487 -3.465 3.487h-11.878
internet -- Public internet -- world
  M3 12a9 9 0 1 0 18 0a9 9 0 0 0 -18 0 | M3.6 9h16.8 | M3.6 15h16.8 | M11.5 3a17 17 0 0 0 0 18 | M12.5 3a17 17 0 0 1 0 18
cdn -- CDN or edge cache -- world-www
  M19.5 7a9 9 0 0 0 -7.5 -4a8.991 8.991 0 0 0 -7.484 4 | M11.5 3a16.989 16.989 0 0 0 -1.826 4 | M12.5 3a16.989 16.989 0 0 1 1.828 4 | M19.5 17a9 9 0 0 1 -7.5 4a8.991 8.991 0 0 1 -7.484 -4 | M11.5 21a16.989 16.989 0 0 1 -1.826 -4 | M12.5 21a16.989 16.989 0 0 0 1.828 -4 | M2 10l1 4l1.5 -4l1.5 4l1 -4 | M17 10l1 4l1.5 -4l1.5 4l1 -4 | M9.5 10l1 4l1.5 -4l1.5 4l1 -4
firewall -- Firewall or perimeter control -- wall
  M4 6a2 2 0 0 1 2 -2h12a2 2 0 0 1 2 2v12a2 2 0 0 1 -2 2h-12a2 2 0 0 1 -2 -2l0 -12 | M4 8h16 | M20 12h-16 | M4 16h16 | M9 4v4 | M14 8v4 | M8 12v4 | M16 12v4 | M11 16v4
vpn -- VPN or encrypted tunnel -- shield-lock
  M12 3a12 12 0 0 0 8.5 3a12 12 0 0 1 -8.5 15a12 12 0 0 1 -8.5 -15a12 12 0 0 0 8.5 -3 | M11 11a1 1 0 1 0 2 0a1 1 0 1 0 -2 0 | M12 12l0 2.5
load-balancer -- Load balancer / traffic split -- arrows-split
  M21 17h-8l-3.5 -5h-6.5 | M21 7h-8l-3.495 5 | M18 10l3 -3l-3 -3 | M18 20l3 -3l-3 -3
gateway -- API gateway or ingress door -- door-enter
  M13 12v.01 | M3 21h18 | M5 21v-16a2 2 0 0 1 2 -2h6m4 10.5v7.5 | M21 7h-7m3 -3l-3 3l3 3
dns -- DNS / name resolution -- tag
  M6.5 7.5a1 1 0 1 0 2 0a1 1 0 1 0 -2 0 | M3 6v5.172a2 2 0 0 0 .586 1.414l7.71 7.71a2.41 2.41 0 0 0 3.408 0l5.592 -5.592a2.41 2.41 0 0 0 0 -3.408l-7.71 -7.71a2 2 0 0 0 -1.414 -.586h-5.172a3 3 0 0 0 -3 3
database -- Relational or document database -- database
  M4 6a8 3 0 1 0 16 0a8 3 0 1 0 -16 0 | M4 6v6a8 3 0 0 0 16 0v-6 | M4 12v6a8 3 0 0 0 16 0v-6
file -- Generic file -- file
  M14 3v4a1 1 0 0 0 1 1h4 | M17 21h-10a2 2 0 0 1 -2 -2v-14a2 2 0 0 1 2 -2h7l5 5v11a2 2 0 0 1 -2 2
log -- Log file / event stream -- file-text
  M14 3v4a1 1 0 0 0 1 1h4 | M17 21h-10a2 2 0 0 1 -2 -2v-14a2 2 0 0 1 2 -2h7l5 5v11a2 2 0 0 1 -2 2 | M9 9l1 0 | M9 13l6 0 | M9 17l6 0
queue -- Message queue / FIFO -- stack-2
  M12 4l-8 4l8 4l8 -4l-8 -4 | M4 12l8 4l8 -4 | M4 16l8 4l8 -4
cache -- Cache layer -- bolt
  M13 3l0 7l6 0l-8 11l0 -7l-6 0l8 -11
bucket -- Object storage -- bucket
  M4 7a8 4 0 1 0 16 0a8 4 0 1 0 -16 0 | M4 7c0 .664 .088 1.324 .263 1.965l2.737 10.035c.5 1.5 2.239 2 5 2s4.5 -.5 5 -2c.333 -1 1.246 -4.345 2.737 -10.035a7.45 7.45 0 0 0 .263 -1.965
backup -- Backup or snapshot -- device-floppy
  M6 4h10l4 4v10a2 2 0 0 1 -2 2h-12a2 2 0 0 1 -2 -2v-12a2 2 0 0 1 2 -2 | M10 14a2 2 0 1 0 4 0a2 2 0 1 0 -4 0 | M14 4l0 4l-6 0l0 -4
search -- Search index / query -- search
  M3 10a7 7 0 1 0 14 0a7 7 0 1 0 -14 0 | M21 21l-6 -6
pod -- Pod (smallest deployable unit) -- hexagon
  M19.875 6.27a2.225 2.225 0 0 1 1.125 1.948v7.284c0 .809 -.443 1.555 -1.158 1.948l-6.75 4.27a2.269 2.269 0 0 1 -2.184 0l-6.75 -4.27a2.225 2.225 0 0 1 -1.158 -1.948v-7.285c0 -.809 .443 -1.554 1.158 -1.947l6.75 -3.98a2.33 2.33 0 0 1 2.25 0l6.75 3.98h-.033
node -- Cluster node -- topology-star
  M8 18a2 2 0 1 0 -4 0a2 2 0 0 0 4 0 | M20 6a2 2 0 1 0 -4 0a2 2 0 0 0 4 0 | M8 6a2 2 0 1 0 -4 0a2 2 0 0 0 4 0 | M20 18a2 2 0 1 0 -4 0a2 2 0 0 0 4 0 | M14 12a2 2 0 1 0 -4 0a2 2 0 0 0 4 0 | M7.5 7.5l3 3 | M7.5 16.5l3 -3 | M13.5 13.5l3 3 | M16.5 7.5l-3 3
service -- Kubernetes service / virtual endpoint -- world-cog
  M21 12a9 9 0 1 0 -8.979 9 | M3.6 9h16.8 | M3.6 15h8.9 | M11.5 3a17 17 0 0 0 0 18 | M12.5 3a16.992 16.992 0 0 1 2.522 10.376 | M17.001 19a2 2 0 1 0 4 0a2 2 0 1 0 -4 0 | M19.001 15.5v1.5 | M19.001 21v1.5 | M22.032 17.25l-1.299 .75 | M17.27 20l-1.3 .75 | M15.97 17.25l1.3 .75 | M20.733 20l1.3 .75
deployment -- Deployment rollout -- rocket
  M4 13a8 8 0 0 1 7 7a6 6 0 0 0 3 -5a9 9 0 0 0 6 -8a3 3 0 0 0 -3 -3a9 9 0 0 0 -8 6a6 6 0 0 0 -5 3 | M7 14a6 6 0 0 0 -3 6a6 6 0 0 0 6 -3 | M14 9a1 1 0 1 0 2 0a1 1 0 1 0 -2 0
ingress -- Ingress controller / route in -- arrow-right-rhombus
  M8 12h13 | M18 9l3 3l-3 3 | M5.5 9.5l-2.5 2.5l2.5 2.5l2.5 -2.5l-2.5 -2.5
volume -- Persistent volume -- device-sd-card
  M7 21h10a2 2 0 0 0 2 -2v-14a2 2 0 0 0 -2 -2h-6.172a2 2 0 0 0 -1.414 .586l-3.828 3.828a2 2 0 0 0 -.586 1.414v10.172a2 2 0 0 0 2 2 | M13 6v2 | M16 6v2 | M10 7v1
api -- API surface / endpoint -- braces
  M7 4a2 2 0 0 0 -2 2v3a2 3 0 0 1 -2 3a2 3 0 0 1 2 3v3a2 2 0 0 0 2 2 | M17 4a2 2 0 0 1 2 2v3a2 3 0 0 0 2 3a2 3 0 0 0 -2 3v3a2 2 0 0 1 -2 2
request -- Outbound request -- arrow-right
  M5 12l14 0 | M13 18l6 -6 | M13 6l6 6
response -- Inbound response -- arrow-left
  M5 12l14 0 | M5 12l6 6 | M5 12l6 -6
sync -- Sync / reconcile loop -- refresh
  M20 11a8.1 8.1 0 0 0 -15.5 -2m-.5 -4v4h4 | M4 13a8.1 8.1 0 0 0 15.5 2m.5 4v-4h-4
lock -- Locked / authenticated -- lock
  M5 13a2 2 0 0 1 2 -2h10a2 2 0 0 1 2 2v6a2 2 0 0 1 -2 2h-10a2 2 0 0 1 -2 -2v-6 | M11 16a1 1 0 1 0 2 0a1 1 0 0 0 -2 0 | M8 11v-4a4 4 0 1 1 8 0v4
key -- Key / secret -- key
  M16.555 3.843l3.602 3.602a2.877 2.877 0 0 1 0 4.069l-2.643 2.643a2.877 2.877 0 0 1 -4.069 0l-.301 -.301l-6.558 6.558a2 2 0 0 1 -1.239 .578l-.175 .008h-1.172a1 1 0 0 1 -.993 -.883l-.007 -.117v-1.172a2 2 0 0 1 .467 -1.284l.119 -.13l.414 -.414h2v-2h2v-2l2.144 -2.144l-.301 -.301a2.877 2.877 0 0 1 0 -4.069l2.643 -2.643a2.877 2.877 0 0 1 4.069 0 | M15 9h.01
alert -- Warning / paged alert -- alert-triangle
  M12 9v4 | M10.363 3.591l-8.106 13.534a1.914 1.914 0 0 0 1.636 2.871h16.214a1.914 1.914 0 0 0 1.636 -2.87l-8.106 -13.536a1.914 1.914 0 0 0 -3.274 0 | M12 16h.01
git-branch -- Branch / fork point -- git-branch
  M5 18a2 2 0 1 0 4 0a2 2 0 1 0 -4 0 | M5 6a2 2 0 1 0 4 0a2 2 0 1 0 -4 0 | M15 6a2 2 0 1 0 4 0a2 2 0 1 0 -4 0 | M7 8l0 8 | M9 18h6a2 2 0 0 0 2 -2v-5 | M14 14l3 -3l3 3
terminal -- Shell / CLI -- terminal
  M5 7l5 5l-5 5 | M12 19l7 0
pipeline -- CI/CD pipeline -- git-merge
  M5 18a2 2 0 1 0 4 0a2 2 0 1 0 -4 0 | M5 6a2 2 0 1 0 4 0a2 2 0 1 0 -4 0 | M15 12a2 2 0 1 0 4 0a2 2 0 1 0 -4 0 | M7 8l0 8 | M7 8a4 4 0 0 0 4 4h4
bug -- Bug / defect -- bug
  M9 9v-1a3 3 0 0 1 6 0v1 | M8 9h8a6 6 0 0 1 1 3v3a5 5 0 0 1 -10 0v-3a6 6 0 0 1 1 -3 | M3 13l4 0 | M17 13l4 0 | M12 20l0 -6 | M4 19l3.35 -2 | M20 19l-3.35 -2 | M4 7l3.75 2.4 | M20 7l-3.75 2.4
monitoring -- Metrics / observability -- chart-line
  M4 19l16 0 | M4 15l4 -6l4 2l4 -5l4 4
test -- Test / experiment -- test-pipe
  M20 8.04l-12.122 12.124a2.857 2.857 0 1 1 -4.041 -4.04l12.122 -12.124 | M7 13h8 | M19 15l1.5 1.6a2 2 0 1 1 -3 0l1.5 -1.6 | M15 3l6 6
directory -- Directory of people or accounts -- address-book
  M20 6v12a2 2 0 0 1 -2 2h-10a2 2 0 0 1 -2 -2v-12a2 2 0 0 1 2 -2h10a2 2 0 0 1 2 2 | M10 16h6 | M11 11a2 2 0 1 0 4 0a2 2 0 1 0 -4 0 | M4 8h3 | M4 12h3 | M4 16h3
sql -- SQL / generic relational query -- sql
  M12 8a2 2 0 0 1 2 2v4a2 2 0 1 1 -4 0v-4a2 2 0 0 1 2 -2 | M17 8v8h4 | M13 15l1 1 | M3 15a1 1 0 0 0 1 1h2a1 1 0 0 0 1 -1v-2a1 1 0 0 0 -1 -1h-2a1 1 0 0 1 -1 -1v-2a1 1 0 0 1 1 -1h2a1 1 0 0 1 1 1
csv-file -- Comma-separated values file -- file-type-csv
  M14 3v4a1 1 0 0 0 1 1h4 | M5 12v-7a2 2 0 0 1 2 -2h7l5 5v4 | M7 16.5a1.5 1.5 0 0 0 -3 0v3a1.5 1.5 0 0 0 3 0 | M10 20.25c0 .414 .336 .75 .75 .75h1.25a1 1 0 0 0 1 -1v-1a1 1 0 0 0 -1 -1h-1a1 1 0 0 1 -1 -1v-1a1 1 0 0 1 1 -1h1.25a.75 .75 0 0 1 .75 .75 | M16 15l2 6l2 -6
text-file -- Plain text file -- file-type-txt
  M14 3v4a1 1 0 0 0 1 1h4 | M14 3v4a1 1 0 0 0 1 1h4 | M16.5 15h3 | M5 12v-7a2 2 0 0 1 2 -2h7l5 5v4 | M4.5 15h3 | M6 15v6 | M18 15v6 | M10 15l4 6 | M10 21l4 -6
```
