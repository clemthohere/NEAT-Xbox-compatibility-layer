# The PC renderer

The game's own renderer decides what to draw; on the console it wrote packets for the console's graphics chip. Here the engine's functions that wrote
those packets are ours, and they make ordinary Direct3D 12 calls on Windows: `crates/hustler-pc/src/render`. The device the engine asks for everything,
its queues, lists and fences, the loading of the game's textures and the picture on the screen are ours as well. Nothing stands between the engine and
Direct3D, and nothing is translated while the game runs: its shaders were rebuilt once, as PC programs, and lie finished in a pack.

The rest of the system is in `docs/PC_SYSTEM.md`.

## The engine's functions

`hooks.rs` has the table, with `hooks_rays.rs` for ray tracing: 84 functions. A place is compared with what this build of the game has there before the first one is changed; one
difference and nothing is changed, and the start stops with an error.

* **Ours**: draws (five kinds), dispatches (graphics and compute contexts), clears, copies, queries, barriers, structures for rays and their memory.
  The engine's code does not run.
* **Passed on**: waits for other queues, writes behind the work, segment ends. The engine's code runs and puts them into its own list, which is an
  object of ours; our list ends before them (see "Submission").
* **Listened to**: lists taken, a texture's first use in a segment, the writing of a view's record, entries of its ready tables, the arena, buffers made, unlocked and released, the end
  of a query segment, the end of the frame.

Calls are entered with every argument register and the vector registers kept. Nothing unwinds into the engine: a panic is counted, the call
returns. A hook of a context that comes from inside another of the same context is refused and counted (`busy`).

A yes or no among the engine's arguments is one byte; the rest of its register is whatever was in it (`hooks::yes`).

## The engine's state

`engine.rs` has the places in the engine's context that passes write and the flushes read: targets, viewport, scissor, topology, vertex and
index buffers, root tables and constants, the pipeline or the program, and the mask of what changed. The mask is used for the engine's tables
only; everything else is compared with what our list has.

There is one main graphics context (`+0x75DEFE8` points at it) which other code of the engine borrows, one graphics and one compute context for each
recording thread, and more for async compute: 11 in all, 9 without async compute. A recorder belongs to a context, not to a thread.

Constants with nothing bound have a record of their own at `+0x75E7540` (views at `+0x75E7570` and `+0x75E7598`): an empty slot is named by
these, never by nought.

## The card

`card.rs`. A console has one graphics chip and its game never asks what that can do. A PC has any card, or several, so this is asked first: shader model
6.6, a million views (binding tier 3), memory filled in piece by piece (tiled resources tier 2), mesh shaders, ray tracing out of ordinary programs
(DXR 1.1), enhanced barriers, and memory of the card's that the processor writes in place (resizable BAR). The first card that has all of it, in
Windows' order for games, is the one; if there is none, the game does not start and the message says what each card lacks.

The device and the queue for graphics are made here, before anything asks for one, with the debug layer (`LARP_D3D12_DEBUG=1`) or the record of
what the card is at (`LARP_D3D12_DRED=1`) in front of it if they are wanted.

## The device

`device.rs`. The engine asks one object for everything it draws with, by the places of its methods in the console's table (160 of them). It was found
to call 45 of those; it calls them through twelve copies it keeps of the device's address (`+0x75DEFF8` to `+0x75DF048`, and `+0x8759D00`), so
the object itself is ours and not a few of its methods. Everything else in the table answers "not there" and is said once in the log, with who
called it (`objects::missing`). Methods that give back a structure get the place for it first and the device second.

What it hands out is what the engine's own code goes on with. Nothing on the card is made for it:

| asked for | is |
|---|---|
| a buffer or a texture | an object that says what it was described as and where it lies in the title's memory (`resources.rs`): in memory the engine has, at a handle of our loader's (see "The files' textures"), or in memory of its own from the title's allocator |
| how large something is | the console's answer, by its way to lay out textures (`sizes.rs`): the engine checks its files against it |
| a view's record | ours, see "Records"; a sampler's is a number in 16 bytes (`samplers.rs`), a target's says object and view (`targets.rs`) |
| a pipeline | the description in the words of the list on disk (`created.rs`) |
| a queue, a list, memory for lists, a fence | see "Submission" |
| a root signature, a heap for queries, a signature for indirect commands | an object that is only there: ours do without theirs |
| what it can do, its screens | what the engine's data and programs are made for |
| the beginning of a frame | see "Pace" |

**An object's place is never memory of something else later.** The engine's code (and ours) looks at objects it may have let go of; the places are ours
for good, the first thing in one says whether an object is there, and a place rests until 1,024 others were used. So a texture of ours goes when the
engine lets go of its object (`Hears::gone`), and no thread has to look for those that went.

### Pace

`pace.rs`. The engine tells its device how long a frame is to be and waits for events: the beginning of a frame, which it only looks at, and the
turn of the picture, for which it does wait before each present. One clock stands for both. It ticks once in the length of a frame, counted from
its start, so being late once does not add up; an event happens once a tick; and what has happened since the last wait is not waited for again. The
engine's settings end at 60 a second: what is as short as that is as short as the player's frame rate (`LARP_FRAME_RATE`) says.

### Reflex

`reflex.rs`, `tickpace.rs`, `queued.rs`. With the `reflex` setting on, each game tick waits before it reads the pads, for as long as the frame loses
nothing by it. How long that is, the engine and the card say:

* **The threads.** The update thread's tick ends in `sync_render`: its first step lets the render thread into the frame, then it waits until that one
  is through with the frame before, and the frame heaps turn. The render thread's frame ends in `await_update`, where it waits to be let in. So the
  render thread takes the tick that came to `sync_render` last, whether the heaps have turned by then or not. By the time that tick lay there, less
  what the render thread stood for it, it could have begun later. (Once it was put down to the tick whose heaps had turned, often the one
  before: ticks were let go a frame too late, by turns, and in heavy streets one frame in five took twice as long.)
* **The card.** Where it is the slowest, frames pile up in front of it instead. A fence behind each call on the graphics queue says when the card was
  through with what came before the next one (`queued.rs`): by the least of these in a frame its tick could have begun later still. Lists on a
  queue beside the graphics queue are followed too (`queued::sent_beside`): the frame is over with the last of them, and while the graphics queue waits
  for one of those queues (`queued::waits_for`) the card counts as busy, not as standing for want of work.

From that each frame's tick has a time of the day at which it was due for the render thread, and one for the card. The next tick's are forecast from
the last twelve, a frame apart, and it is let go so much sooner than them that nobody stands for more than 0.4 ms a frame, going by how far off the
last forecasts were. The later of the two counts. Both have to be put down to the tick they were made for: the next one may have begun before the
render thread takes this one. The driver's own (`NvAPI_D3D_Sleep`) begins a tick for when the card is through with the frame before, which
is too late for an engine that sends its lists all through a frame: threads and card then stand. It is used where NVIDIA's frame generation makes
frames, and with `LARP_REFLEX_PACE=driver`. While ours is used the driver's mode is off (without its sleep it would hold frames back in the present)
and the markers go on. With the rate, every five seconds, the log has a line of the ticks: the waits, who stood for whom, and how old the input was
when the card was through with its frame.

## Memory

`space.rs`. The engine has one address for processor and card, does arithmetic on it and stores it in views. So the card has the same space:
reserved buffers of 4 GiB, one every 2 GiB; card memory stands behind the 64 KiB granules that hold buffers, from the first buffer there until
six frames after the last one went (frames that count, see below). It is card memory the processor writes in place (`GPU_UPLOAD`, resizable BAR).

* **What the engine only writes lies in the card's memory. What it reads back lies in ordinary memory, with a copy on the card.** The processor
  needs 649 ns to read a word of the card's memory and 10 ns for one of its own; with the whole block of the frames' data (220 MiB: arena, frame
  heaps, the pool of materials' constants) on the card the game ran at 12 frames a second. So the first 120 MiB, which the engine only writes, are
  the card's, mapped, and the last 100 MiB behind them (three frame heaps, pools of transforms, the lasting data of what is placed in the world) are
  ordinary memory: one stretch for the processor, for the engine takes one address from another to get the card's.
* **The engine says when the card is to see the copied part** (`cached.rs`). On the console it is memory the processor keeps in its caches, which the
  card does not look into, so the engine has them written back over each stretch it is done with (`+0x4E4B670`, a loop of `clwb`, called from 33
  places: the frame heaps and the lasting data once a frame in a job (`+0x2678250`) the card waits for, single draws as they are described). That is
  where the bytes go to the card's copy: 17 MiB a frame on the street, nothing watched or guessed. Reading them over the bus instead cost the card 1.5 ms
  of a frame at 2560x1440 (lists of culled things, cables).
  The engine forgets one thing: `+0x35A3B80` says a draw's block is done and then writes the draw's record of 92 bytes behind it. The function that puts
  the draw into a batch says so again; the record of a draw that goes into none stays in the caches, from where it reaches the console's memory by itself,
  for the caches are small. We say it at the call (`draw_described`). `LARP_PC_RENDER_CACHED_CHECK=1` finds such things: it keeps what was said, and
  at each turn of the frame heaps looks whether what was written by the turn before has been said since, by whom how much, and now and then
  at all of the memory. What is left there are the links between the free pieces of the transforms' pools, which are the processor's own.
* **The frame heaps' turn does not overtake the copying** (`turns.rs`). With each frame the engine counts on (`+0x302810`), starts that job, and soon
  after turns the heaps (`+0x26784B0`: its variables name the memory of the frame after). The job reads the variables as it comes to each heap, and
  nothing keeps the turn from being first; on the console the job was over in time. Copying takes longer: 0.7 ms a frame, and 34 ms in a build with
  counters in every loop. There a job copied heaps that had just begun anew, the frame's own data never reached the card, and it drew with what two
  or three frames before had left: arms without skin for single frames, and in the strand hair's programs numbers of descriptors that are none, which
  lost the device (an MMU fault, always at the same instruction). So what is to be copied is written down at the count, a job takes the oldest frame
  that is left, the counts reach the card's queue in their order, and a turn that would use a heap again before it was copied waits for that or does
  it. `LARP_PC_RENDER_LATE_FRAMES=<ms>` has every job come so much later, to see that it does no harm.
* **The newest bytes win.** Of two that write a line back from a cache none can put old bytes over new ones; of two that copy, one can. The job copies the
  lasting data whole while threads go on with it, so it looks behind every 64 KiB whether somebody said meanwhile that a piece there is done, and
  copies those again.
* **The title's own memory is shown to the card only where somebody needs it** (`Space::show`, `Wants`). Some buffers are the processor's and the
  card's at once, without a word when one of them has written; those lie in the title's own memory, which the card reaches over the bus. So do the rows
  of a texture that the processor reads in place (`InPlace`), for as long as the engine has the texture. And so does what is named by an address of
  which nobody said what lies there, or until when: rows for one copy, results of queries and clocks. The piece of 16 MiB around it is opened as a
  whole, but only the granules asked for are shown, and it is kept who needs them and which bytes were named.
* **Streamed memory is not.** Windows opens memory for the card by its address, and then reads the first byte of every page and writes it back (`pieces.rs`):
  what another thread wrote there in between is lost, and the page never goes back to Windows. So only pieces that were opened when they were new are
  shown. In streamed memory lie the dents of cars: the engine makes a mesh's vertices anew, in memory both processors use, when something hits it. They get
  a copy when the engine has filled them, like any other vertices (`Buffers::filled`). And a view of streamed memory that no buffer was announced for yet
  shows the place on the card where that will be. (Until 12-23 each such page was opened by its address. In the log that was "did not go back".)
  What still is says so in the log ("opened by their address"), with who asked.
* **A buffer of the card's alone takes their place** (`Space::hold`) unless a buffer that both use, or something named beside its bytes, lies in the same
  64 KiB. What was named within its bytes was this buffer, before the engine said so, or is gone: no two things lie at one address. The engine writes a
  buffer's views before it says that it made it; a view nobody has said anything about for 0.2 ms shows the title's memory until then
  (`Views::settle`), and when a buffer takes the place the views written before are written again (`Views::moved`).
* Until 12-23 the whole piece stayed shown for good: after a few changes of the lighting's settings its work buffers lay behind the bus, or partly nowhere,
  and the picture was blurred, dark, and took up to five times as long. The log's `space:` line counts what is named and which buffers lie with
  others; `LARP_PC_RENDER_SPACE=1` writes down each (`vtest\named_memory.py` reads that).
* **Memory goes back.** Granules are dealt out of heaps of 4 MiB, the first heaps first; one that nothing was in for 300 frames or five seconds
  goes back to the card (all but twelve), and at once when the card's memory is short. Places in the windows still show a heap's tiles after their buffers went, so before a heap goes those are pointed at
  nothing: they read as noughts, and no stray read finds memory that is somebody else's or nobody's. The field that structures for rays lie in
  does the same with blocks of 2 MiB (`field.rs`). (Until 12-22 nothing went back: at 2560x1440 a trip from the street to the beach left 3.5 GB of
  heaps for 1.4 GB of buffers and 1.6 GB for 0.2 GB of structures, the card's 12 GB ran over, and the game went at 3 to 5 frames a second.)
* **A frame counts only when the card is through with the older ones** (`ends.rs`). What lists used goes to others six frames after nobody wants it any
  more: granules, textures, views and their places, structures for rays, memory for the processor's copies. That is long enough while the engine waits
  for the card, which it lets fall two frames behind. But a loading screen goes by at four milliseconds a frame while another thread still fills a
  list; lists there took up to 58 ms, and six such frames are over in 25. So all these counters go on together (`Renderer::frame`), and only when the
  card is through with every list that was begun before the last three frames that counted (`Submission::through`, which pipelines go by as well). Until
  then a frame of the engine's changes nothing. After ten seconds they go on all the same, and the log warns: there is a list that does not
  end. The log's line with the frames says how many did not count.
* **When there is not enough**, Windows puts some of it away into ordinary memory, and what it put away stays there for a while after there is
  room again. It begins with what counts least, and by itself Direct3D counts only textures that are drawn to for more than the rest: structures
  for rays in a heap of ours went first, and the light then read them from there, at 3 frames a second. So those come above everything, the
  engine's buffers beside the drawn textures (`card::stays`), and the textures of the files are the first to go. Every five seconds the
  log says what lies on the card and beside it.
* **The old pictures go before the new ones come.** After a change of some settings the engine gives up 2 GB of pictures and makes as much in one
  frame. A texture that is given up otherwise waits for six frames to pass; both sets were more than the card had, and who went through such
  settings quickly had one more with each, until there was no memory at all. The engine puts the new ones into the memory of the old ones: so when it
  makes their *objects*, neither the card nor anybody who records for it uses the old ones. That is the moment (`Textures::make_room`, from
  `Hears::made`): when 256 MiB are waiting, the renderer sees to it that no list of its own is begun that the card is not through with
  (`Submission::still`; none can be begun meanwhile), takes the old ones out of every view (the engine's tables have records of them for longer) and
  lets them go. It takes a millisecond to come to that. If it does not in 20, the frames pass as before. A texture somebody still holds waits too.
  The log tells of both (`pictures anew: …`). When a list first *uses* a new one it is too late for this: others are begun by then, and may have
  copies of views of the old. Doing it there lost the card after eighteen changes.
* **One change at a time.** The next change of a setting goes to the engine when less than 512 MiB of the pictures before are left to go
  (`settings::asked`).
* **Nobody waits for memory.** Memory of the card that the processor sees takes 0.35 ms for each MiB to make and 0.25 ms to give back, whatever
  the size of the heap (a heap only the card sees: 0.2 ms). So a thread keeps 32 MiB ready and gives back what is not needed (`Space::work`).
  Putting tiles behind addresses is work of a queue, done 0.1 ms later (`mapper.rs`). The processor needs none of it: it writes through the
  heap's own address. The card's queues wait for it before the next list, on the card, if it is not done yet (`Submission::run`).
* **What is to be mapped goes to that queue in one go.** One call and its signal take 40 to 60 us, for one tile or a hundred, and until 12-23 each buffer had
  its own, under the lock all others wait at: when a street came into sight, 283 of them took 12 ms of a frame of 38. Now it is only written down, and a thread
  that does nothing else takes it to the queue a moment later, or whoever submits lists before that. Of a place that was asked for twice the last counts.
* A buffer the processor fills is copied there when it is made and at each unlock (`buffers.rs`). From 256 KiB on a thread of ours (`pc-copies`) copies
  what was unlocked while the engine's goes on, and whoever hands lists to the card, or gives such memory back, first sees to it that it is done (`copies.rs`).
  An unlock all but never says which part was written: 36 MiB a frame in the city. `LARP_PC_RENDER_COPIES=0` copies on the engine's threads.
* Most of that were the buffers of the rays' scene, each as large as a scene may get, with a few hundred entries in it. Where the engine unlocks one of these it has
  just counted what it wrote, so the call goes over a function of ours that looks at the count (`written.rs`). `LARP_PC_RENDER_WRITTEN=0` copies them whole.
* Memory both read and write at any time is shown to the card where it lies (a placed cross-adapter buffer over it). That takes whole granules of
  64 KiB that Windows gave in one piece. The title commits its heap for both processors page by page, so for this mode it is laid out larger and
  committed in granules, and those the card sees are not given back (`system/memory.rs`).

**Never ask Windows about memory (`VirtualQuery`) on a path that runs in every frame.** It walks to the end of the region of the same kind: 136 us for
64 MiB, 2.1 ms for the title's gigabyte. One such question for each word a queue waits for, under a lock, brought the game from 50 to 10 frames a
second. `files::word` reads one without asking.

The programs name constants by an address below 2 GiB. Constants above get a second, short address that shows the same memory.

The space spans 47 bits; only stretches that hold something are reserved. A view must begin at a multiple of its element, counted from its buffer's
beginning. That is given by where the buffers begin for all elements but one: **texels of 12 bytes** (three floats). For those there are more windows
over the same memory, which begin one and two granules earlier (a granule is 4 more than a multiple of 12), so that one of the three fits any
address (`Space::on_twelve`). They are made on demand; the log counts their granules.

### Constants

A PC card takes constant buffers on multiples of 256 bytes, the console's on 16. So: constant buffers get memory on 256 when they are made
(`hooks.rs::constants_memory`); the pool of materials' constants hands out blocks on 256 (`pool.rs`, and see Sizes); where the engine asks its allocators for room
for constants of a frame, the number in its code that said 16 says 256 (`on256.rs`, 18 places); constants inside the files' memory are copied once and kept until their 64 KiB are written again (`kept.rs`, which tells by
`Space::stamp`). Whatever is left is copied for the list that uses it and counted (`beside`). Copies of constants that the card itself writes would go
stale; no such constants are copied since they lie on 256 from the start.

### Sizes

The engine has fixed sizes for what it keeps constants in, measured with 16 bytes from one to the next. With 256 they fill up faster, and nothing
of the engine's says so. **Whatever has a fixed size and holds constants has to be watched.**

* **The pool of materials' constants** had 18 MiB, of which the old path used 3 to 13. With blocks on 256 it ran full within four minutes, in
  one burst of 18,000 blocks as the camera came close to the player. The engine's own way of taking a block then answers with the address 16
  bytes before the pool and marks everything up to its cursor as taken for good. Now it has 64 MiB: the engine reads how large the parts of
  the frames' data are to be at one place (`+0xA943918`) and how they are shared out from a list of numbers in KiB (the eighth of the first
  argument of `+0xCC8170`); both are raised before it reads them, and the block, the pool, its map and the views of all that come out right by
  themselves. When it is full all the same, everybody gets the same spare piece at its beginning: a wrong colour, not a wrong write.
* **Pages of the frames' memory** (216 of 128 KiB): a thread that finds none sleeps a millisecond at a time until the card is done with the oldest
  one. A street takes 65 a frame. The log says how long threads waited.
* **The frame heaps** (draw records, transforms, lists of instances) stop the game when they run over; they hold no constants. The log has the
  most a frame used of each.
* **Memory for lists**: one object for a page, see Submission.

## Textures

`textures.rs`. A target, a depth texture or one that shaders write is a texture of ours, made from the engine's description in the PC's own layout
**when something is first done with it**: it is bound as a target, copied into, or a barrier of the engine's says that shaders write it next. The
engine makes 1,190 of them while it starts, 4 GB at 2560x1440 (on the console, too, their memory is dealt out up front); a frame works in 380 to 540, about half
of that. Views written before show nothing; `Views` notes them by the object, and `Views::born` writes them anew when the texture is made. A use
that is missed shows as something missing in the picture, never as a card that stops. The log counts the textures nothing was done with yet and
those of them that have a view for shaders to write. One of the game's files that is copied into becomes ours at its first copy, and begins as the
file's: what is not copied over stays.

A depth texture cannot be written by shaders on a PC. One the engine writes so has a twin for each plane (`Tex::twins`) in a plain format; it is copied
there before and back behind. The engine's formats 118, 119 and 120 are depth formats that are read as 32-bit, 16-bit and packed ones.
(The light classes depend on it: a program writes each block's class into a depth texture, and the lighting's draws test for "equal". Without the
twin whole blocks of 128 pixels stayed dark.)

What the engine's barriers say of such a texture is that shaders write it, not how much of it. Three programs do less than that (`layouts::known`; from Tequila):
the one that lays out what the lights need writes both planes all over, the one that makes the depth as large as the screen writes all of the depth plane, and the
one that sorts the materials' tiles writes some of the depth plane and nothing of the stencil. In front of the first two what was there is not copied to the twins (if
the groups cover the texture), and for the third the stencil stays where it is; whatever comes next brings it over (`Tracker::does`, `Tracker::others`).
`LARP_PC_RENDER_HAND_ALL=1`: everything is copied.

### What the processor reads

The game's code reads a few textures the card draws (the exposure, what lies under the crosshair, a map's tiles, the water's heights). Those it lays out in
plain rows (word 11 of the description is `0x100`), one level and one slice; 68 at the beach. At the end of a frame in which the card wrote one, its rows
are copied to where the title expects them, over the bus into its own memory (`Tex::in_place`, `Recorder::rows_in_place`): 9 MB and 0.38 ms a frame if all are.

But plain rows do not say that the processor reads them. 6.25 of those MiB were the working textures of the water's simulation, which only the card uses. So a
copy is made only if the title can have the address (`asked.rs`, `resources::Way`; from Tequila): it gave the memory itself, or it asked the texture's object
where that lies (`0x58`), or it locked the texture (`0x40`). Where the engine takes the memory while it makes the object, the address is written down nowhere, and
every way to it leads through our object. This is told behind the two calls of the engine's function for it (`0x193de10`), which are compared with the bytes
expected; if they are others, every texture counts as known, and all are copied.

* The mark lies in the object: it is there before the texture of ours is, and gone with the object, whoever has its place next.
* The first 64 copies of a texture are made though nobody asked. Who has it made and looks some frames later finds what he always did.
* What was left out is remembered. If somebody asks later, it is copied at the next frame's end (one more, if it was written on the compute queue).
* What we ask ourselves to make a view (`resources::lies_at`) does not count.

The log says of each such texture once how the title came by its address, or that it is left out from now on (`rows for the title's processor`),
and the line `textures:` how many copies there were in a frame, and how many were left out. `LARP_PC_RENDER_ROWS_ALL=1`: all are copied.

Items of the engine's that read a level of any other texture are copied into a block of the title's when the engine asks (`copy_item`). The title reads
either a frame or more later, without a fence.

Buffers it reads come in rings of three: the card writes one, the engine notes the frame (`+53f1950`), and looks into it some frames later. Where the
title's own memory is shown to the card there is nothing to do. A buffer of such a ring that has memory of the card's instead is copied right behind
the note, and its bytes go to the title's memory when the card is through with that list (`rings.rs`; the line of the buffers counts them). The bounds
of the particles' emitters are the card's on purpose (`rings::alone`): programs write them with atomics, seven for each particle, and over the bus
that took 660814153af43185 ten times as long (0.30 to 0.55 ms in a storm; 0.033 to 0.043 since).

## The files' textures

`files.rs` (the books), `files_card.rs` (memory, textures, the queue that copies), `files_tiles.rs` (how a texture lies in its bytes).

The engine streams a texture's levels by itself: it decides which it wants, asks its storage queue for their bytes, and writes the views. The
functions in which it took, grew and gave back their memory are replaced for good (`engine/textures.rs`), so there is no console memory for
them on the PC: where the engine kept an address it has a **handle** (`handles.rs`), which they put where the engine's own
streaming put an address.

| | |
|---|---|
| whole | all levels from one on, read as one piece; a texture that gets finer gets a new handle |
| in place | grows and shrinks under the same handle, one read for the new levels, or one for each level and slice |
| loaded | came whole with its resource; the title's memory is free as soon as the handle is there |

A handle has a row of **changes**: the levels it is to have next. The way of one:

1. Its reads land in ordinary memory of ours (`Blocks`). Requests come in any order and may overlap; bytes are counted once.
2. The thread that brings a read's last byte finds the levels that lie whole in it and lays their tiles out in rows (`Read::lay`, about 2 GB/s for
   each thread), in buffers the card can read.
3. When all reads of a change are there, and it is the handle's oldest, it is completed: a texture for exactly these levels, filled with the rows
   and with the levels the older texture has. If a read failed, or levels in between never came, the older one stays. What is whole is never given
   up for something that is not.
4. The thread `pc-files` makes the texture and sends the copies to a **copy queue** of its own. When that has passed its fence, the slots that show
   the handle are written anew (`Shows::arrived`). No list of the frame waits for it, and no slot shows a texture that is not finished.

Such a texture is written by nobody once it can be seen. It lies in the layout COMMON for good: no barriers.

**Work that is done only once** must not find a texture that is still on its way. The engine copies tiles of a map out of a texture it has just
loaded, once, and lets go of it; on the console the bytes are there by then. A tile copied from nothing stays empty (a patch of the sea was
missing at the beach, in two visits of ten). So a slot says that something is coming (`Views::is_coming`), and a draw or dispatch that is about to
read it waits (`Views::bring`), up to 50 ms, for one that is on its way; never for one that is not there at all.
`LARP_PC_RENDER_LATE_FILES=<ms>` makes all of them late, to see what depends on it.

Whole textures nobody shows any more are kept by their name in the files and their first level, for as long as Windows says the card has room (1 GB is left
to everybody else), the oldest go first. When the engine wants one again nothing is read.

Memory comes in heaps of 64 MiB, dealt out in steps of 64 KiB; textures whose finest level has at most 64 KiB come from heaps of 4 MiB in steps of 4 KiB. The
first heap with room is taken, so that the last ones run empty and go. When the card is short of memory, and when many heaps have holes, the textures that are
left in the emptiest move together: each is copied into a new place, its slots change over, and the old one goes when the last list that read it
is done. (A trip into the rain went 824 MB over the card's memory before, 52 MB with it.)

**Nobody hands a slot what it is to show.** A slot hears "look again" and looks itself, under its own lock (`Shows::arrived`, `awaited`: they get a
function to ask, not an answer). Two threads that each carry an answer of their own time to a slot may arrive in the wrong order: the older one stood
there for good, and draws waited 50 ms for something that had come.

Textures of the game's that lie in its own memory at a plain address (about ten in a frame) are read from there by the same books: when the engine makes
an object there, when it closes a lock it wrote through, when its film player has a picture ready, and now and then, for what nobody says.

## Views

`views.rs`. The engine names a view by its number in one heap of its own; slot `n` of the card's heap is view `n`, written when the engine writes
the view's record. Programs read a table of words, one for each entry: the slot, or the short address of constants. The words of all persistent
views lie in the engine's order, so its ready tables need no copy at all. A table the engine puts together for a draw is a run of words of ours.

| slots | what |
|---|---|
| 0 .. 606,781 | the engine's persistent views |
| 606,782 | nothing (null) |
| 606,783 | the arena, raw |
| 606,784 .. +3 | tables, shifts, null, strides: the table every root signature has |
| behind | a ring for the views made for one draw |

A raw view on the PC begins at a multiple of 16 bytes; the rest is a shift, which stands in the word of a table and in `t253`.

### Records

The engine keeps a record of 32 bytes for each view and has its device write it (`Writer`). Ours (`records.rs`) are a tag, the kind of view, and all
that a view needs, with nothing to look up elsewhere. Copies of a record are as good as the record. The functions in place of the title's
streaming write views of handles without a device; they come to the same `Writer` (`pc_interop::own_views`).

**A record outlives what it is of.** The engine keeps copies in its ready tables and never says that one is old. On the console such a record shows whatever
is in the memory by then, which does no harm. Ours name the object, whose address is used again, so a record says which of the objects at that address it
means (`resources::Name`: 16 bits that count them). One that is gone shows nothing. (When a setting makes the engine set up its pictures anew, some
2,300 records of that kind are read in a second. Before they had the count, one of a stencil came upon a buffer, and the card's device was gone.)

**No view reaches the card that it could not make**, for it answers with the loss of the device: a texture is asked for its dimensions, levels, slices and
formats first (`Tex::view`, `Tex::target_view`, for the files' textures `files_card.rs`), and the card for the formats it reads buffers in.

**Places of single views go back late** (`given_back.rs`). The engine takes them from a list of free places and gives one back while lists that read it are
still on their way; on the console a counter of the queue holds it. Ours keeps what was given back for as many frames as the card may be behind and
then puts it on the engine's list: 1.3 million in five and a half minutes of driving between two places, at most 38,330 held at a time.

### Copies of records

**A persistent view is always in the slot with its place's number.** Many programs index the heap by such numbers out of the game's data, so nothing may
stand elsewhere, and nothing else may stand there.

The engine fills its ready tables with copies of persistent records. A place of a table need not have a view of its own then: it may **borrow** the slot of
the place it was copied from (`places.rs`). But the engine also makes views in one scratch place, copies them and uses the scratch place again. So a
borrower keeps to the slot only for as long as the view in it is made from the very words the borrower holds; it gets a view of its own before the
lender's slot is written with other words. Nobody borrows from a place that changed within the last 120 frames. (Without this rule a table named
whatever the scratch place held last: the sky's light came out orange.)

## Barriers

`layouts.rs`. Every texture is in the layout `COMMON` at both ends of every list of ours. In a list, three things leave it: what shaders write
(the engine says so by its barriers and by first uses), targets while they are bound, and depth.
A texture's change of layout names exactly what is done in the layout it is written in (`Layout::uses`): with "anything by anybody" on both
sides such a change costs the card 2.6 us, with the use named 0.5 us (`barriers_cost.rs` measures it).

What single things cost an RTX card in a row of 400, by `tools/card-cost`: a call with a barrier in front of a small dispatch 1.0 us, whether it
is one for all memory or changes the layouts of 1 or of 32 textures, small or 3840x2160; the same in front of arguments of the card's 1.7 us; a
draw and a dispatch by turns, with no barrier between them, 0.2 us. Without a barrier a dispatch takes 0.04 us, and arguments of the card's,
another pipeline or another root signature add nothing to that. So the number of calls with a barrier is what counts, 800 to 1,200 in a frame.

**Waits** (`waits.rs`). The engine writes down what waits for what as Direct3D does: stages before and after, and what they do to memory. That is given to the card
as it is said, for all memory, for a buffer of the engine's is a piece of one of ours. Before that each of them was a wait for everything, and the card stood
still between small dispatches that have nothing to do with each other (`LARP_PC_RENDER_EXACT_WAITS=0`: so still). These wait for everything and are waited for:

* whatever the engine has words for that we do not know, or that Direct3D would refuse in a barrier for all memory;
* the engine's compute queues;
* every command of our own (`Tracker::emit`): what the engine said is not said of that;
* the beginning and the end of a list, but the first is left out where the list before it on the queue ended with one. Where the engine only splits its list
  textures stay where they are and the next one goes on from there (`Open::behind`, `Open::leads`): it has to run right behind it. If it never comes, a list of
  ours takes the textures home (`Submission::end_split`). `LARP_PC_RENDER_LEAN_LISTS=0`: neither.

The programs of the engine that read numbers of groups or indices as shaders do are in it (`Wait::of`). The rules and most of the code are Tequila's
(github.com/recompdev/tequila, 7d5d33a6 and its fixes, GPL-3.0).

## The recorder

`recorder.rs`: one for each context of the engine. It opens a list at the first command, compares the context with what the list has, and sets
what differs. A draw waits for a pipeline that is not made yet, up to five seconds (`LARP_PC_RENDER_WAIT=0` leaves it out instead): the engine draws
many things once and keeps the result, and a draw that is left out is missing for good. What cannot be drawn is counted by reason, and the first of
each reason is logged.

The recorders of the engine's threads share no counts: each has its own and hands them in when a list ends. Adding to a shared one from eight threads
at each draw cost a third of the frame.

Corner cases that are the console's: rectangles are three corners (`Rectangles`), fans and quads use the engine's own index buffers, a part of
each quad of pixels is drawn by the program's own form for it (stage `Quad`).

### Dispatches in parts

A card takes 65,535 groups in a row and runs none of a larger dispatch, or as much of it as the driver pleases. The title has several with a group for
every few pixels: at 2560 x 1440 (4K with DLSS Quality) the light that comes back from things takes up to 115,200, and a part of the picture would go
without. `parts.rs` runs them in parts, each of which is told the number of its first group (`Source::FirstGroupX`, a word the translated programs add
to their group's own). A number the processor knows is shared out by it. For eleven programs, whose number the card writes and that can come that far, a
program of ours (`shaders/parts.hlsl`) makes four records of the one, and those of no groups cost next to nothing. At 1920 x 1088 all fit in the
first. More than four parts (a picture of 7680 x 4320 without DLSS) are not made: such a number goes as 65,535.

### Tapes

A frame's recording is over when its longest job is. In the city that is the lighting's with 12.2 ms, and 6.8 of those were spent in the driver's calls that fill the
list; none of them has an answer. So in a job that takes 2 ms or more (`engine/order.rs` knows) the recorder puts its calls on a tape, a ring of 512 KiB, which takes
some ten nanoseconds each, and goes on. One of six threads (`pc-tape-0` to `5`) plays the tape into the list: the same calls in the same order (`tape.rs`).

* **The recorder has a `List`**, with the API's calls under their names. Whoever needs the API's own list dereferences it and waits until all that was told before
  is in it, so a call that is not made for the tape is slow there and never wrong.
* **An ended list has its place in the engine's order at once** (`Order::Later`); whoever hands it to the card waits until it is played and closed.
* **What a call names** stays until the card is through with the list, and a list counts as begun until then. What the API reads only during the call goes on the tape
  as a copy. The descriptors of targets are read when the call is played: before a recorder writes over its oldest ones, all tapes play what they have.
* **A new pipeline state is still set by one thread alone the first time**, now by the player.
* While the calls themselves are looked at (the timing of the driver's calls, a frame that is written down, the crash record), no list goes over a tape.

The line "recorded" in the log says how many lists were played, how often a job found no tape free, and how long a recorder waited for its player, for room on the
tape, and a queue for a list.

## Pipelines before play

The engine creates every pipeline it has while it starts, some 84,000, and never says which it will draw with; it draws with a few thousand. The first
compile of a pipeline takes the driver 100 to 400 ms, and with `LARP_PC_RENDER_WAIT` a draw stands still that long: the first visit to a place
stuttered for half a minute. So, as other games of the PC do it, everything is compiled before play and kept:

* **`compiled.rs`: what the driver made** (its "cached blob") is kept in `pipelines/pc/` of the cache folder: `pipelines.bin` with the blobs one
  behind the other, `pipelines.list` with a line of 48 bytes for each. Both only grow, a blob first and its line behind it, so breaking off costs one
  pipeline at the most. They begin with the card, the driver's version and the build of Direct3D (the program's own, `D3D12\D3D12Core.dll`; what
  one build kept another refuses, Windows' own too): with another one both begin anew. The name of a blob is made of the
  pipeline's description, its root signature and the digests of both programs, so a changed program makes only its own pipelines compile again.
  A blob the driver refuses is counted and made anew. From disk a pipeline takes about a millisecond, but only if its other half is there, too:
* **The other half is with Windows.** The blob has the first half of the compiler's work, five sixths of it. The code the card runs is the second. The driver
  gives that to Windows, which keeps it in a folder that belongs to the path of the program (`D3DSCache\<number>` in the user's `AppData\Local`), and
  no call says whether it has one. Where it is missing, a pipeline with a blob takes 14 ms in the middle and up to 660, and for each the driver's own threads
  ("D3D Background Thread") go on for 0.28 s behind the game's back. So `finished.rs` writes down the names of those that were made in a program at this
  path (`finished-<number>.bin`, beside the blobs). It begins with the time Windows' file was made: if somebody empties the folder, as Windows
  offers when it tidies up, there is another file afterwards, and nothing counts as finished.
* **And Windows' file is not always at hand.** It is a database that every lookup of the driver's goes through. While the game runs the driver compiles some
  programs again by what it saw of them, and puts them in there; once a minute or so Windows works 4 MB of its journal into the file, which takes 60 to 90 ms on
  this PC's disk, and whoever looks for a program meanwhile waits that long (`D3DSCache.dll` holds a lock; seen in the stacks of the long frames of 12-23). In
  22 minutes of driving this made nearly all of the longest frames. Seven of ten programs made in that time had been drawn with before and were only not
  there. So all of those are made at the start, and stay (below). For one a draw waited 20 ms and more for, the log says how much of that its thread was at
  work: next to nothing means that it stood at that lock.

  What was tried with 568 pipelines that had been drawn with, on one thread, each time in a program at a path the driver had never seen
  (`trial.rs`, 12-23, driver 621.47):

  | | made in | the driver's own threads |
  |---|---|---|
  | with our blobs | 27.5 s | 160 s |
  | the same program started again | 0.9 s | 1.4 s |
  | with blobs taken anew when the driver was through | 26.9 s | 157 s |
  | from a library of Direct3D's (`ID3D12PipelineLibrary`) | 26.9 s | 157 s |
  | started again without the driver's own file (`NVIDIA\DXCache`) | 0.9 s | 1.4 s |
  | started again without Windows' folder | 27.3 s | 158 s |
  | started again without blobs | 118.5 s | 1.3 s |
* **`ahead.rs`: what was drawn with** is written down in `drawn.bin` when a draw first wants it, and every half minute which of them were drawn with
  since. The next start makes them, three quarters of what may stay (below), behind what draws wait for: what was drawn with last first, because that is
  where the player goes on.
  (The lists of the last minutes begin so that a version that does not know them passes over them. When there is too much of them, a start writes the
  file anew in the order they say.)
* **What stands beside a missed one is made with it.** More has been drawn with than is made ahead, and who comes into a street none of the last
  runs saw misses fifty pipelines in one frame. The recorder came to them one after the other, each took 3.5 ms from disk, and the frame 145. Now the first
  draw that has to wait also asks for the 64 before and the 64 after its pipeline in the list of what was drawn with (`ahead::Beside`), because
  what came into the picture together stands together there. They are made by the threads that have nothing to do, before all that is made
  ahead, behind all that a draw waits for; and when a draw comes to one of them, that goes to the front. `LARP_PC_RENDER_BESIDE=0` turns it off.
  The log counts them ("were made with one that was missed").
* **Not all stay.** The driver has 0.3 to 0.5 MB of ordinary memory for a state, none of the card's. The engine's 84,000 are out of the question, and all
  that was ever drawn with grows with every hour of play. So 4,096 stay at the most, 8,192 on a PC with 32 GB and 16,384 on one with more
  (`LARP_PC_RENDER_PIPELINES=<n>`): once a second
  (`Pipelines::turn`, the thread `pc-pipelines`) those nobody wanted for longest go, but none that a draw wanted within the last minute. When a
  draw wants one again it is made from disk, in two thousandths of a second. The driver does not give the memory back to Windows, but takes it for the
  next ones: 4,454 pipelines made one after the other took 1.1 GB when 1,000 could stay, and all of them together 2.0 (`ahead.rs` has the test that
  measures it).
  * A draw first notes the turn in the pipeline and then looks for its state; who takes the state away takes it first and looks at the note then. So one
    of the two always sees the other. A draw that finds none asks for it behind the same lock the state is taken away under.
  * A list does not hold on to the states set in it. One that was taken away goes when the card is through with all lists begun before that
    (`Submission::through`).
* **`prepare.rs`: the step before play.** What is kept is of use to one driver only, so a first start and every new driver leave nothing. The start then has
  everything compiled that the engine is known to create, and shows a window (`panels/waiting.rs`): how far it is, how long that takes, and "Quit" for
  whoever does not want to wait. The game begins only when everything is compiled; what is done by then stays either way, and the next start goes on
  there.
  * Whether something is missing takes two seconds to find out (the lists have 111,000 pipelines, and each asks for its programs in the pack). From a hard
    disk it was 36, so the pack is read ahead there, in order: 6. Once nothing is missing, `ready-<number>.bin` says so (a number for each path the program
    was started from), with a name made of the card, its driver, the build of Direct3D, the pack and the lists, how long the list of what is kept was, and
    which file Windows had its half in. With that a start looks at six files.
  * Another process compiles: this program once more, from the same place, because of Windows' half. So what the compiler takes of memory goes with it. It
    runs below normal priority, on all of the processor's threads but two. The two share a page of memory: how many are done of how many, whether the
    player quit, and at the end which files the driver and Windows have something of it in. If the game goes, the other one does, too, and one that
    gives no sign of life for two minutes before it has said how much there is to do is ended.
  * How far it is goes by what is left to do and not by how many: a pipeline whose two programs the driver has just had takes it 3 ms, the first of a pair
    220 on average and one of the large programs of compute 15 seconds. The driver's time goes with the length of a program's code
    (`Pipelines::work`: so many milliseconds for each KiB, by kind), and what is expected this way was within 5 % of what it took.
  * With less than a minute of one thread's work missing there is no window, unless it takes longer than six seconds. What this PC's own list has (below)
    is compiled beside the game, a few after each run.
  * The window stays until the game's own is in front: otherwise Windows gives the foreground to another program, and the game begins behind that one.
  * The raw versions of the shadows' programs, which no list of the engine's has, are compiled with the rest.
  * After a change of the pack nearly every pipeline is another one. Once all that is wanted is known, what is kept besides gives its room back
    (`compiled.rs`, `sweep`): Windows takes it out of the middle of `pipelines.bin`, which then has holes, so next to nothing is written.
  * `LARP_PC_RENDER_COMPILE=<threads>` (1: all of the processor's but two) starts a process that only does this and ends, by hand as well.
    `LARP_PC_RENDER_PREPARE=0`: the start does not look.

  Known is what this PC saw (`created-pipelines.bin`, which grows with every run) and what any run saw (`<name of the pack>.pipelines` beside
  the pack, in the same format). It takes both: the engine makes nearly all of its pipelines while it starts, but some only where it needs
  them. A trip over the whole map met seven that a list of 83,600 did not have; the lists of four caches together have 99,168. In order of how much
  they are wanted: what was drawn with, what shares its programs, the rest, and at last the forms with the quad mask (what fades in or out is drawn with
  those) of every kind that was ever drawn with it. Among those that are wanted alike, first one of each pair of programs, the largest first, and then all
  the others, which cost next to nothing by then; so no long one is left for the end, when only a few threads would have something to do. All 99,162 took
  8.5 minutes with 14 threads (on a Ryzen 7800X3D, 12-23), 3.2 GB of memory at the most and 2.2 GB on disk; breaking off and beginning again is fine.
  Six cannot be made: a pixel program without a plain form. Where the blobs are there and only Windows' half is missing (the program lies somewhere else
  now, or the folder was emptied), 111,426 took 2.9 minutes and 1.0 GB in Windows' folder.

  Making only what is likely to be drawn with is no way out: of 368 pipelines that a drive through the city met for the first time, 120 stood among the
  first 16,000 of that order and 139 among the first 64,000.

The driver keeps something of its own besides, in files that belong to the path of the program, too (`NVIDIA\DXCache`). It can be told not to
(`ShaderCacheControl`) only where Windows is set up for developers; the start's line says which (`driver.rs`). It opens its file at the first pipeline it has
to compile itself, and reads it whole. With one of 4 GB, which is what compiling everything once left, the game stood still for 2.3 seconds in the
middle of play and had 3.6 GB less memory from then on; and it is of no use to us, as the table says. Hence:

* the process that compiles says at its end which files these are, and the game deletes them before the driver has opened them there;
* at every start the driver gets a small program to compile that it cannot know (`driver::wake`), so what it loads and opens, it does then.

`LARP_PC_RENDER_KEEP=0` does without all of this.

**What a start costs can be tried** (`trial.rs`): with `LARP_PC_RENDER_TRY=<folder>` the process of `LARP_PC_RENDER_COMPILE` makes pipelines as a run does
instead, and writes how long each took into `trial.csv` there, and what it could keep of them into `trial.kept`. `_MOST=<n>`: so many of those drawn with
(1,000); `_PART=<from>-<to>`: of the step's whole order, on all threads; `_FROM=<trial.kept>`: with the blobs of another trial (an empty file: with none);
`_LIBRARY=write` or a file: with a library of Direct3D's; `_WAITS=0`: ends without waiting for the driver's own threads. It says nothing true about a first
time in a program at a path that was there before.

### Outputs that nothing reads

NVIDIA's cards keep room for all that a mesh program *declares*, for every vertex and primitive it may give out, from the start of a group until its triangles
are set up. Tequila measured it on an RTX 4080: a pair of processors holds `49152 / (vertices × components × 4 + primitives × 3)` groups. The title's programs
declare 128 of both, so with 25 components it is three groups, from 48 on it is one, and the processors stay nearly empty while those wait for their loads.
A program of the title's writes what any of its pixel programs reads. `meshtrim.rs` (from Tequila) takes what this pixel program does not read out of the finished
code of both, where the card then holds more groups and held fewer than eight. The other instructions stay as they are. Such a pipeline is kept
under a name of its own. `LARP_MESH_TRIM=0`: none; `all`: also those that hold more. `LARP_PC_RENDER_MESH_VERTICES=1` is for measuring only: the programs say
that they have as many triangles as vertices, so that a listing's counts tell how many vertices the groups have (the picture is nonsense).

**Packed pairs.** Where that is not enough, a pair may stand in the pack a second time (form 4) with its 16-bit values two to a word, as the console hands them on. The usual
translation makes a whole number of each, and asking for `half` in the signature does not help: a column takes the same room. In this form the mesh program hands on whole numbers with two
halves in each, constant over the triangle, and the pixel program takes those of the three corners and weighs them itself, as the console's does (`emit::translate_packed`). Which
values go so follows from the title's own signature, the same on both sides, so any two that the title compiled together fit. The renderer takes both
programs of a pair in this form or neither, and only where the card then holds more groups; what is not read is left out of these as well.
`LARP_MESH_PACK` has the values of `LARP_MESH_TRIM`. The pack has the form only for pairs of its list of pipelines that gain by it (`meshes.rs` of the pack builder, whose log
says how many): for every program that could have one it would be half as large again.

(A third way did not pay: the mesh program writes each vertex's values into a buffer of the card's and hands on only where they lie, the pixel program reads those of
its three corners. 960 to 990 pipelines drew so. At 3840x2160, in five views with the world stopped, frames took 28.3, 24.9, 24.5, 24.7 and 28.3 ms with it and 28.1, 24.6,
24.9, 25.0 and 27.9 without. It was here until 2026-12-26, as form 8 of the pack.)

### A program both ways

Of a compute or pixel program we wrote ourselves the pack has the translation too (form 7), whole and with its own bindings, unless the program traces rays, reads what such a one wrote in a
layout of its own, or has a raw version. `LARP_PC_RENDER_TITLES=1` runs the translations, `=<hash>+<hash>` those of some: to tell whose a fault is, and with `LARP_PC_RENDER_TIMES`
what a program of ours saves. The two programs that make the picture (7c649c422f6208e4 with DLSS, 6318f669e4f17d65 at full size) stand the other way round, because only
their translation takes the settings for a screen in HDR: ours runs where the game draws for none, which is settled when the first of their pipelines is made.

### Mesh programs written by hand

`native/shaders/replace/meshes` (from Tequila) has mesh programs written in the terms of the *usual* translation: they read its words, registers and tables, views in the root signature and
all, and hand on the same values. So nothing but the code changes. The pack has the translation as always and ours beside it (form 5, and 6 where the pair is packed), and the renderer takes
ours: `LARP_NATIVE_MESHES=0` has it take the translation. The pack builder takes one only for NVIDIA's cards, if the translation binds what it was written for (a digest in
`meshes.rs`) and if what it hands on is the same: names, kinds, columns, how each is weighed, the most vertices and triangles. Else its log says why, and the translation runs.

What the translations are slow at is waiting for one word after the other, fifteen to twenty times in a row; ours ask for all that can be asked for at a time. Tequila's
measurements with the draws of a frame by day, without their pixels, on an RTX 4080 (milliseconds; none of it was measured here yet):

| program | draws, groups | usual form: translated, ours | packed form: translated, ours |
|---|---|---|---|
| `a6a6702e5c2a8ba9`, plants | 184, 2821 | 0.470, 0.285 | 0.355, 0.220 |
| `df4b2c7798c14c90`, plants that flutter and give way | 302, 2768 | 0.616, 0.430 | 0.477, 0.334 |
| `fd08d25a8c755b78`, things on one bone | 23, 633 | 0.188, 0.071 | 0.095, 0.037 |
| `0a2ea81ca59d6510`, the same with less handed on | 132, 532 | 0.067, 0.026 | 0.067, 0.026 |
| `29f7805ffefc2e63`, things on up to four bones | 36, 267 | 0.034, 0.019 | 0.034, 0.019 |

Counts, triangles and `SV_Position` are the same bits as the translations' there. `SV_Position` has to be `precise`: the depth pass draws some of `fd08d25a8c755b78`'s pieces first, with
`3cb9c0c4c2b74d03`, and the main pass tests against that depth, so with one bit less what is behind shows.

### Samplers in programs

Most of the game's programs have samplers of their own ("static" ones, in the root signature). NVIDIA's driver has a table of all different ones, in the
order it hears of them, and what it compiles has their places in that table in it. So has what we keep, and the driver takes it in the next run
whatever the places are then: the pipeline reads through other samplers, and neither an error nor the log says so. (Seen as few colours and
blotches on faces: the table the last pass looks colours up in was read without mixing. The driver's own files do not have this mistake.)

Hence `sampler_places.rs`: the 27 samplers of the game's 27,649 programs are named to the driver before anything else is made with the device, always in
one order, and stay. **The list may only grow at its end.** A pipeline with a sampler that is not in it is not kept. Their places are also part of what a
kept pipeline is named by, so what was kept under another order — or before the naming to the driver was written — is not read but made anew. And because
somebody else may have been first, an overlay or a mod, one program is kept with the others (`places.bin`) that reads through all 27 and has to read what it should;
if it does not, the kept pipelines are left alone in this run, and the log says why. That takes 5 ms.

## Structures for rays

On the console the engine builds these with programs of its own, in the console's format. Ours are the card's: `rays.rs` (memory and what is in it),
`structures.rs` (the builds), `hooks_rays.rs` (the engine's fifteen places: memory, sizes, release, files' structures, and the build, copy and unpack
functions of both kinds of contexts), `shaders/rays.hlsl`.

* **Memory.** The engine asks for memory for a structure and gets an address of a reserved buffer of ours (2 GiB, filled as it is dealt out). It is
  the card's own address, so the engine's instance descriptions and views name the right structure without any translation. Sizes come from the
  driver.
* **Addresses that are nobody else's.** The engine keeps the address of a file's structure in one word, first where its bytes would be unpacked in the
  file's own memory, then the one we put there; which it is is told by the number. The card deals out its addresses and Windows the program's, and neither
  knows of the other. In some starts the pool of what is streamed lay where the structures' addresses do. Then every large file that came to lie there
  was taken for one that has its structure already, and rays went through it (in the log: "a structure without memory of ours", "of a file"). So
  the same numbers are reserved in the program, before any of the game's code runs; if somebody has them, the card is asked for others (`field.rs`).
* **The engine's arena.** Structures that change each frame lie in one stretch the engine deals out itself; it gets a stretch of the same buffer.
  The first piece begins where the stretch does and is given back by the same call as the whole stretch: the engine's own allocator is asked which of
  the two is meant. It is asked as well when something is built at an address of the stretch that we know nothing of ("found in the engine's
  books" in the line "structures"). What even it does not know is not built: "a structure without memory of ours", and the log names the first dozen,
  with when and why the address ended.
* **Structures of the game's files** are in the console's format. What we build comes from the geometry the file's record names, at the time the
  engine asks for the copy.
* **Packed geometry.** Triangles packed by the console's tool and positions of 8 bytes are unpacked on the card before the build
  (`triangles`, `corners` of `rays.hlsl`).
* **Which way a triangle faces.** Some programs (reflections) look that up for the triangle a ray hit, on the console from its corners. Each
  structure of triangles has it in a pool (`u254`), a word a triangle (`rt_normal.hlsli`), and a top level has a list, one word for each instance,
  of where (`u248`, `u249`). The word is `all ones` where there is none: the program has a path for it.
* **Smaller copies.** A finished size is written into the engine's own buffer for it; nought there means "not yet, ask again". On NVIDIA cards an update
  neither carries the flag for this nor asks for a size: the driver may hang.
* **What cannot be built** becomes an empty structure and is counted, so that rays come through.
* **An entry's address says nothing about which structure it is.** The engine keeps its entries (one a structure) in two pairs of hash tables and
  carries those in use over from one half to the other each frame, so the place an entry stood in belongs to somebody else soon after. What was not
  carried over goes on a list, and the function that works that list off is the only one that gives a structure of a file back. Ours are given back
  there and nowhere else (`hooks_rays.rs`). (Until 12-22 a structure was also given back when a new one came to the same entry: other builds
  got its memory while instances still named it, and in some runs a piece of far scenery stood over the street and kept the sky's light out.)
* **Lists of instances are cleaned** all the same, as a guard: a card's builder may never come back from an instance whose address is no structure.
  The build takes a copy of the list, in which `instances` of `rays.hlsl` has struck out (address 0) every instance whose structure is not a
  built one of ours or that lies nowhere. The list of places tells: `all ones` is "no structure here", one less is "a structure without
  corners". It is marked when a structure is given back. With the crash record on (`LARP_D3D12_DRED=1`) each such instance is counted with its reason:
  there should be none.
* **Addresses as numbers.** The 13 programs that trace also read their structure's address (they compare it to tell what a hit is in). The word
  comes out of the same view (`Source::Address`).

* **What an update needs** is remembered with the structure instead of asked of the driver again (some 320 updates a frame in the city). The line
  "structures" in the log says how long the recording threads took for them, and how much of that was the list's calls.

A program names a structure by a view in a table; it is bound as a root view (`t248` and on). `rt_pack.py` of the notes puts these rows into the
binding data. `LARP_PC_RENDER_RAYS=0` builds nothing: every structure is an empty one.

**Programs written by hand take a table's word as a view's number** wherever they do not read constants with it. The binding data has to
name those entries (`slot_views`), or the recorder hands out the short address the other programs understand as well, the program looks up
an empty view and reads zeros. Six of the 13 are such programs. (Until render-3.pack those rows were missing: every ray of the reflections and of the shadows that go with
them began at "not a number", which looks like glass that reflects nothing but sky.)
Which entries those are is read out of the compiled program (`table_reads.py` beside the pack's tool): every load from t252 is followed back to the word of `b0` and the entry it belongs to, and
an entry counts as "a number only" when nothing asks for its top bit. All 64 programs of the game that trace rays are written by hand or converted and in the pack since render-4.pack, with them
the six that do not convert at all (their data comes from their `.interface` files), so no program of the game is missing.

**What a program can touch** is known from what is bound for it when it reads only entries of its tables and root views. Some programs also take
views at numbers they find in memory (a material's textures, by the game's root parameter that is the whole heap): of these nothing can be said.
The translator notes such a read (`emit::reads_views_by_number`) and the pack says of all others that they name what they read (bit 2 of the flags
of the binding data; `Bindings::named`, and `Plan::named` where it holds for every stage). Of a program written by hand, and in a pack made
before there was the bit, it is not known and stands as "no". A game library older than the bit refuses such a pack: the two go together.

What to look at when rays go wrong: `LARP_PC_RENDER_LOOK=rays` with a `shot` keeps all structures of the frame, each one's life (`-past.txt`), the lists of
instances and which way the triangles face.

### Micromaps

A leaf is two triangles with a picture on them, and most of the picture is a hole. For each triangle a ray meets there the program has to read the
picture and say whether something is there. RTX cards from the 40 series on can be told beforehand where nothing is (an *opacity micromap*: the triangle in up to
16,384 small ones, two bits each), and then go on by themselves. `micromaps.rs` (what becomes of each structure), `micromaps_lists.rs` (what a list does for them),
`micromaps_bake.rs` (what a micromap says; no card needed), `shaders/micromaps.hlsl`.

* **Only "nothing here" or "ask the program" is said**, never "something is here". Every test of the programs (which side, whose leaf, how far) goes
  on as before for whatever may be there, so a ray that asks for each leaf hits the same with and without. A small triangle is "nothing" if no
  sample in it can reach the alpha the programs ask for: in any of the first four levels, however it is filtered, with a margin.
* **Two pictures change, to the better**: rays that take every triangle as solid (`FORCE_OPAQUE`, the far part of the sun's raw trace) go through holes a
  micromap says are there. Before, such leaves threw the shadow of whole triangles. And the title's reflections go through a few holes at the most
  and take the next leaf whole ("Leaves in mirrors"): a hole a micromap knows of is not counted.
* **What a triangle's picture is** stands in the records of the materials (116 bytes each), which only an instance leads to. So a structure is built
  as always, its geometry is kept, and `instances` of `rays.hlsl` notes which records it is used with. Then the card looks at the pictures and the
  places in them, a thread makes the micromap, and the card builds the structure a second time with it, its *double*, and makes that smaller. All
  of it takes some fifty frames, a few structures at a time, and nothing waits for it.
* **A place the player comes to has hundreds at once** (`micromaps_work.rs`). Up to four threads take them, the smallest first. How finely a structure is cut is
  settled before anything is looked at: a tree of 25,000 triangles, each with a large piece of the picture for itself, comes to 4 MiB at the most. A triangle
  is cut only where its picture has both holes and leaf in it, which counts of holes by blocks of 4 by 4 tell at once. (With one thread, first come first
  served and every small triangle looked at, such a tree took minutes, and all others waited behind it.) And structures of the same triangles
  with the same picture, as each tree in the wind has one of its own, share what was made for the first, on the card as well. The line `structures:` says
  how many wait for a thread, and how long it took from the first instance seen.
* **An instance gets the double only if its records are those it was made by** (`instances` compares a sum over the words that matter). With other
  materials, or a texture that came anew, it gets the plain one, and the double is made again.
* **Leaves that move** (the engine brings their structure up to date in every frame) keep their places in the pictures, so their micromaps stay. Only
  the double has to move: it is built out of the engine's own corners the next time these move, for some frames both are brought up to date, and from then on
  the double alone, so the card has no more to do than before. The first one stands still then. So every instance gets the double, and one with
  other materials has its micromaps switched off (`DISABLE_OMMS`). When the materials change, both move again until every list has the first one, and
  the double goes. The engine's own memory and sizes are not touched: a double lies in memory of ours.
* **Without**: the solid, water and panes, structures of more than 32 geometries or 100,000 triangles, a few triangles out of a long list of corners, cards
  before tier 1.2. The line `structures:` of the log ends with the counts: first those since the start, with why some were left alone, then what there is
  *now*, with why some go without. (The two do not add up: a structure the engine gave back is in the first only.)
* **Every program that traces has to be told** when it is made (`TRACES_THEM`, a flag of the pipeline from Agility SDK 1.620 on, valid for programs of before shader
  model 6.9): one that is not may do anything where it meets a micromap. So these pipelines have other names among the kept ones, and are compiled
  once more. An older Direct3D refuses the flag, though it may speak of tier 1.2: with one, rays go without micromaps, and the log says so.

`LARP_PC_RENDER_MICROMAPS=0` does without. The tests on the card (`micromaps_tests.rs`) compare 4,096 rays in every frame from the first build to the double,
once with leaves that lie still and once with leaves that move in every frame.
It needs the program's own Direct3D (`HUSTLER_D3D12`, [Checks](PC_SYSTEM.md#checks)).

### Leaves in mirrors

The title saves where a ray of its reflections meets leaves. It counts the holes the ray goes through (none for some pixels, one for others, a few
for the best, by a word of the pass before and by its constants) and takes the next leaf whole. And it reads the leaves' pictures at a level that fits a
ray as wide as one of its constants says, for every size of the screen: trees in a mirror are ragged clumps, while solid things beside them have clean
edges. In glass it saves more: one hole is all a ray gets, so what stands behind the first leaf is a whole card with straight edges, and each picture is read at
its fourth level. Here the six programs that trace the reflections go through 24 holes, for solid things, water and glass alike, and take a leaf from its
material's own least alpha on. While Ray Reconstruction makes the picture a ray is no wider at a leaf than a pixel of the finished picture
(`shaders/replace/mirror_leaves.hlsli`). Two words of ours say so, in the place of two of the engine's that the programs do not read (`mirror_leaves.rs`).
`LARP_MIRROR_LEAVES=0`: as the title has it.

A tree some 60 m away and more is none of this: the engine has a simplified one in the rays' scene then, twice, as a card for the sun's rays (mask 0x20) and as a
solid body of 576 triangles without a picture of its own (0x40), and mirrors show that body. (A window at the motel, which the pass for water draws, `w6=1` in
the list: without 0x40 the whole tree is gone.) How far depends on the size of the tree and on its kind, not on the player's settings, which move only what is
drawn. Here the engine compares with numbers of ours, and trees are real ones four times as far (`engine/mirror_trees.rs`, `LARP_MIRROR_TREES`; a line of the log
says how far the title has them). `set mirror_trees <times>` in a scene tries others. And the programs that shade what a ray hits read its pictures at the level
`7 + log2(2 * way * width)`, whatever a texture's size: for 128 texels a metre and a ray twice as wide as a pixel that is drawn. With DLSS at twice the size
that is four pixels of the finished picture, two levels too coarse: letters in a window had 6 to 8 pixels from dark to light, edges 2. So while Ray Reconstruction makes
the picture these programs get their constants from us, with a ray as wide as a pixel of the finished picture. `set mirror_levels <n>` in a
scene gives them one `2^n` times narrower than the title's, to compare. `docs/scenes/window.txt` tries both.

### Shadows for Ray Reconstruction

While Ray Reconstruction makes the picture, the traces of the sun's and the lamps' shadows run in raw versions (`shaders/replace/raw`, form 3 of the
pack): one ray a pixel, no history, no filter. The passes behind them that only smooth are left out. The first trace of a chain decides for all of it
(`raw_shadows.rs`). The sun's traces at the full rate have no raw version; they do the same by a word of ours (`sun_rr.hlsli`). The line
`raw shadows:` of the log counts both ways.

What they cost depends on whether something that moves throws the shadow (bit 1 of a block's word, `hit_moved` of `shaders/replace/raw/sun_surface.hlsli`): a
pixel near such a shadow gets 4 to 8 rays, any other 2. In a frozen scene that went on and off by itself: at the motel the two large traces took 4.9 ms at one
moment and 1.5 at another, with the same settings and the same picture. So compare the times of two frozen shots without these two
(`693d1d787d4a22eb`, `ffd9788ba9fec033`), or where both show the same.

### Path traced light

`path_tracing` in the menu (`LARP_PATH_TRACING`; off, light, normal, high, max; `render/paths.rs`) puts our own light in the place of the engine's:
what bounces, what mirrors, the lamps, the sun's shadows, glass, water and the light of the surfaces in the haze. The programs come from VIPT 0.3.4 by
noasden (`shaders/paths`, `compile.ps1` compiles them; 70 for each of two sizes of picture, up to 2.1 and up to 5 million pixels). They ask for rays in
compute programs, one bounce of all of them after the other, and reuse what they found: light reservoirs over frames and neighbours (ReSTIR), hints of where light
came from, and a cache of light by place.

- **Where they run**: beside dispatches of the engine's known by their hashes (`Role`). Before one, a program of ours runs with the tables of
  that dispatch and copies what it reads into our buffer (`tables.rs`: hand-made bindings, `paths/recorded.rs`: when). Behind the engine's last pass over
  its light, its mirrors, its glass or its water another writes ours over its picture.
- **What they hit**: the structures the engine's probes are traced through, each triangle's side from our list of triangles, the sizes for the
  levels of textures from the vertices themselves. The near one holds all there is around the camera, up to a distance the engine says (`near` in the
  log). The far one holds the same places too, as simply as they look from afar, a little beside the real ones: it counts only from where a ray
  leaves what is near (`farFrom`), and for the sun from some metres on. Traced along all of a ray it laid a plain sheet over the street and its kerbs in
  mirrors, and shade on what stands beside it. Mirrors meet what the engine's own rays for them meet (`MIRROR_SEES`): locks of hair and small
  things on walls too. The rays that make the sun's shadows in the picture go through the near structure of the engine's own
  rays of the sun instead (`Role::SunRays`), and with the lists of materials those rays read, which are taken over there too. The probes' structure has every
  simplified tree twice, solid for light that bounces (mask 0x40) and as a card with its picture as the sun sees it (0x20): rays towards the sun from what is
  mirrored or lit by a bounce take the cards (`SUN_SEES`).
- **The sun behind clouds**: the engine makes a wider disc of it the less of its light they let through, so that thin things cast no shadow any more. Ours takes
  the width from the constants of the engine's own rays (`sunRecords`, `sunDisc`; `sun_wide` in the log, clear and clouded, and `sun_through`). With both
  shades that soft, the engine's shadow counts for what it lets through less than ours does in the pixels around (`sunCompose`), or it would be there twice.
- **Rooms behind glass**: panes are single sheets that look out, and as solid as walls for the rays. A ray from the room to a street lamp or the sun does not meet
  them from behind (`fromBehind`), as the engine's own rays to its lamps do not. The glass of doors seems to have two sides, though: for what is seen through glass
  `paneOf` asks the rays' scene what stands where the engine drew that glass, and rays to the lamps go through all that is made of the same
  (`clearThrough`). From outside panes stay solid. The probes' structure also has blocks in windows and doors (mask 0x08), which keep what bounces out of
  rooms; rays to the lamps and the sun leave them out, as the structures of the engine's own do not have them (`LAMP_SEES`, `SUN_SEES`). With
  `LARP_PATH_TELL=1` the log has a line "between a lamp and what is behind glass" for each material that stands there, whichever way it faces, and
  whether it is the pane that is looked through (`pane_known`, `is_that_pane`).
- **What is left out**: the engine's probes, its reflections, its gather of the light and the filter behind it (`LARP_PATH_CUT` takes the sum of 1, 2, 16
  and 4 for these, to compare). The shadow maps stay: the haze reads them, and hair and folds are finer in them than in the structures. The sun's own
  traces run with the engine's filter instead of raw, as ours lays a ray of its own over them.
- **Haze behind a mirror**: the engine lays its haze between the eye and the surface, so a skyline stood pale over water and dark in it. After the
  engine's last pass over its haze `airKnown` (`instead.hlsl`) looks at how much light that lets through, by a way's rise and length, and keeps the
  mean over the frames; `hazed` (`path.hlsl`) takes as much from what mirrors, varnish, glass and water show and adds the sky low over there.
  `air_near` and `air_far` in the log are what a kilometre takes, over 128 m and 1024 m. `LARP_PATH_HAZE=0` leaves it out, to compare.
- **What it needs**: an NVIDIA RTX card, DLSS and Ray Reconstruction, which it turns on. What the denoiser is told of comes from the paths: how far
  mirrored things are, the surfaces' relief, how quickly the light changes (`rr_decode.hlsl` with `PATHS`). While something is missing the engine's own
  light stays and the menu says why (`hindered`).
- **What it takes**: a buffer of 435 MiB (966 for the larger size), only while it is on. A driver that has never seen the programs needs half a minute for them; the
  game goes on with its own light meanwhile. The line `path tracing:` of the log says how many rays there were and what they met.

**Its one buffer** is bound by its address alone, so the card holds no program to its end. A place in the row of rays that nobody had written was taken for a ray,
which can lead 100 MB past the end: most likely that is how the card was lost at `high`. `shaders/paths/bounds.hlsli` stands before every access now: what lies past the end is the end.

## Copies

`transfer.rs`: clears with the values the engine keeps for them, copies between textures, buffers and rows of texels in memory, and queries with
heaps of ours whose answers go where the engine reads them.

## Submission

`objects.rs` (what the engine takes for the console's queues, lists and fences) and `submit.rs` (what goes to the card).

The engine's lists are the order. A list of the engine's is an object of ours with a row of orders in it: run this list of ours, wait until a word is at
least so much, write a word, tell when the card is here. Our recorder's lists are filed there as they end; the waits and writes come from the
engine's own code, which calls the list's methods for them. When the engine gives a list to its queue the row is taken out at once: it uses the list
again right after the call.

The queues: one for graphics and four for computing, each a queue of the card's, and two for the end of a frame ("Present"). `Submission::go` works the rows off: what follows one another without a
wait goes to the card in one call (110 calls a frame before, about 5 now).

* **Words.** The engine's waits compare for "at least", and its values only rise; each word is a place in the title's memory. A write behind work of ours
  becomes a signal of the queue's fence, and a wait for that word a wait for the signal, on the card. A wait for a word the processor writes
  (one a frame) holds that queue's row back until the word is there.
* **Whoever sleeps on a word has to be woken.** On the console the engine's threads watch the memory of a word; here they sleep on it (`Word::wait`, in
  place of the engine's `+0x4FB0A90`), so `Word::reached` stores and wakes. Without the call they woke by their time-out: 40 frames a second
  instead of 47. The log says how many waits ended which way; "not woken" has to stay at nought.
* **Allocators.** The engine has an object "memory for lists" for each page of its arena (216 for each kind) and nobody there checks for an empty
  pool. Two noted on one page are one too many when many threads record, so `tokens.rs` gives the older one back. Ours are only there to be asked for: the
  allocators of our lists are the recorders'.

What this brought: the frames of a still camera follow each other within 0.1 ms (2.3 to 2.8 ms before), and computing beside the graphics works
(50 frames a second at the beach against 47 without, with five recording threads instead of eight).

Computing beside the graphics needs a second context for the thread that records it, and the engine has places for twelve in all. With its own five recording
threads that fits. In five frozen views of the city at 4K it took 0.9 to 1.4 ms off a frame (24.6 to 28.1 ms). On a drive at 1440p it brought 54.9 frames a
second instead of 53.1, but the slowest came later (99 of 100 within 26.4 ms instead of 24.7): five threads are done with recording after 15 ms, eight after
10. So eight threads can share the three contexts there is room for (`engine/beside_shared.rs`, `LARP_PC_BESIDE_SHARED=1`); the log says which jobs have
one, whether they asked for it and used it, and how long jobs waited for one.

## Present

`present.rs` knows when a frame ends, `screen.rs` shows it. When the engine calls its queue's present, on the thread that feeds the queues, one small list
draws a triangle into the next buffer of the window: the engine's picture, its interface over it, the panels, and for a test scene a copy to read back.
Then the window's present (`screen.rs`; the window itself is `system/window.rs`). The picture's
buffers are ours, three of them. HDR is the player's setting and changes the buffers' format and the last step of the shader (`shaders/screen.hlsl`).

**The end of a frame beside the next one** (`overlap.rs`, from Tequila; the queues in `submit.rs`). It is there when asked for: `LARP_PC_RENDER_OVERLAP=1`. Ray
Reconstruction takes 5.4 ms of a frame at 4K on an RTX 5080 for laptops (2.7 ms at 1440p) and only computes, and what the engine does behind it (exposure, bloom, the interface) comes on top.
The engine has sent the next frame's lists by then, but on one queue they wait. So Ray Reconstruction runs on a queue for computing, and what follows it up to the present on
a second one for graphics, the window's; the engine's own queue goes on with the next frame at once, which begins with culling and geometry. No picture is held back: each frame's
end still comes behind all of its beginning, in the same order. The two share the card, so a picture can take longer from its first list to the window than without: look at the delay
as well as at the frames in a second.

* **Two lists for one evaluation.** Ray Reconstruction's inputs are clean colours and movements that are made from the engine's (`dlss::decodes`). That goes on the engine's queue, at
  the end of a list that also makes the copies; the evaluation alone (`dlss::evaluates`) is a list for the queue beside (`Recorder::alone`). An evaluation that creates, starts anew, or is
  one of the first eight in a row stays whole, in one list on the engine's queue (`dlss::goes_on`), and so does Super Resolution without Ray Reconstruction.
* **Who waits for whom.** Every list says what it reads and writes (`Touch`): textures, bytes in the title's memory, structures for rays. A list of the next frame
  that writes what the end still reads, or reads what it writes, waits for the end, and with it all that follow on that queue. A list that does not say
  (a table of views whose length the engine does not give, work of our own) waits too, so what is not known costs time and is never wrong. All else is known: a program
  finds its views in the tables it is given (those written by hand name none and are taken to read all of them, and to write to those that can be written, but for the few that the pack says write nowhere: bit 3 of the flags), and the pack takes none that reads the title's memory by address.
* **Copies.** Where one texture stands in the way, the end reads a copy made at the end of the frame's geometry (`Twin`): the depth buffer, two small volumes, and so on. They are found
  while playing: the first frame waits, the next one has the copy. At most 16 of them and 128 MiB. A program that is given a view's number in a table is given the copy's. The picture of
  one texel with the exposure goes the other way: the next frame reads what it was a frame before.
* **The light's measure.** Sixteen bytes that say how bright the picture is to be. The engine has two places for them and writes them in turn at the end of a
  frame. The next frame's draws read the new one, its lights and all behind them the older one. The end writes the new one into memory of ours, and it is
  brought to its place just before the next end begins: until then the draws find there what it had two frames before. So their measure is one frame older
  than that of the lights, where it was one frame newer. It moves slowly, and where the picture changes at once there is no end beside the next frame.
* **Copies for the title's processor.** The last thing in a frame are copies of textures and buffers to where the processor reads them. A list that does nothing
  else, of things the end was not at, runs in front of the end, on the engine's queue: the next frame may write them early on.
  The card's clock, which the title asks behind the last draws of every frame, is read in a list of its own and runs in front of the end as well.
* **Words.** A word the end writes is said by the end's queue; if the next frame says it again, by the same queue, behind both.
* **The next frame but one.** The engine's thread for the frames waits until the card is done with the one before the last (`+0x2474740`), and then has little more than
  half a frame's time to get the first lists out. If it waited for the end too, they would come too late and the card would run dry. So it goes
  on when all but the end is through (`Word::wait_soon`), if the end is no concern of the frame that begins (`End::is_apart`). What the engine writes anew
  for each frame it has three times, or keeps by the card's own word, but for one frame heap (18 MiB) that had two turns. It gets a third where
  the engine reads how many there are (`engine::three_turns`). An end that is at one of the other two heaps with fewer, or that
  hands the processor an answer (the card's clock, a copy), is waited for as before, and so is a frame without an end. `LARP_PC_RENDER_RUNS_ON=0`: always.
* **When not.** With generated pictures, which are made of what the engine's queue has at the present; while the renderer takes pictures of its lists; when the window changes; in the
  first eight pictures of Ray Reconstruction. Then the engine's queue waits for the end and goes on as before.

What it brings (RTX 5080 for laptops, the same street by day in turns of one run, `old=end` against `usual`): at 4K 28.8 ms a frame instead of 30.2, but the card is through with a frame
80 ms after its tick began instead of 75 (the difference is good to 4 ms); at 1440p, where the processor has its share in the time, 22.4 ms instead of 21.6. No more long frames than without. So it
stays something to ask for.

The log says how many ends ran beside the next frame, how often a list had to wait and for what. `LARP_PC_RENDER_OVERLAP=says`: the log has every reason to wait there is, with the
list it is in; a folder's path: the same, and a file for each hundredth such frame with what its lists touch. `old=end` in `LARP_PC_TURNS` puts Ray Reconstruction back on
the engine's queue for as long as the turn lasts; the window keeps the queue it has.

### Sharpening

What DLSS makes is sharpened before the engine goes on with it (`sharpen.rs`; the player's `upscaler_sharpening`, 0.2 where nothing is said, and
`upscaler_sharpener`: AMD's RCAS, or its CAS). DLSS writes a texture of ours then, and the filter (`shaders/sharpen.hlsl`) writes from there into the
engine's, so no picture is copied. The engine's picture is linear light at that point: the filter works on a scale that is even to the eye, and holds what
comes out to a little over the brightest of its neighbours. The programs are compiled on a thread when they are first wanted; until then, and where they
cannot be made, DLSS writes where the engine wants it.

### Panels

`src/panels/`: how the game runs, in a corner of the picture (F9: how fast, all of it, off), and the player's settings (F10). Nothing of a panel is
drawn by the card but the panel itself: a thread of ours works out what it says (`page.rs`), Windows' own drawing makes a picture of it in ordinary
memory (`paint.rs`), and the present lays that over the frame, texel for texel, from memory the card reads directly. A panel is painted anew when
something on it changes, the figures four times a second. While none is open, that is a look at one number a frame, and the thread sleeps.

The keys come from the window (`panels::message`, before the input side sees them), pads are read by the thread while the menu is open, and the game
hears of neither then.

Pixels are drawn four at a time, and at a panel's edge some of the four lie outside of it. Nobody sees what comes of those, but they read too, and
memory given by its address alone has no length the card could hold them to: the first version lost the device. The shader keeps them inside.

## Long frames

`render/slow.rs`. A player feels the few long frames. Whatever of ours can hold one up adds how long it did to a sum of its kind: a draw that waits for its
graphics program or for a texture, a texture that is made, memory that is mapped or comes from Windows, lists and pictures handed over, a thread that
sleeps until the card is so far. When the window shows a frame that took half as long again as they did before (and 6 ms more), the sums' growth since the
last frame is kept; with the rate, every five seconds, the log has the four longest: their number, how long they took, when they were over, and what there
was of each kind. All threads count together, so it can be more than the frame took. What is usual is the middle one of the last ninety.

If next to nothing is there, the engine itself was slow. `LARP_PC_RENDER_LOOKS=1` shows with what (`render/looks.rs`): a thread waits for the next picture,
and when that is late it looks at the stacks of all threads, every eight milliseconds until the picture is there. Each is stopped for some microseconds
then; in usual frames nobody is, but for one look every three seconds to compare with. The log has the stacks by numbers.

With the same switch the calls into the driver are timed (`slow::begins`): one that takes a millisecond or more has a line of its own, with the programs,
how long ago their state was made and how often a list had it set. (The first dispatch or draw with a program costs no more than the others, a microsecond,
measured with 300 of the game's programs that came from disk. What takes long now and then is the driver putting another version of a program in place, one it
compiled behind our back while the game ran.)

Nothing slow happens under a lock that every draw needs: textures of the engine's are made outside the book's lock and only entered under it (two threads
may make the same one at once; the first in stays), and each of the engine's shared tables has a lock of its own while it is written (`engine/tables.rs`).

## Looking at it

* Every `LARP_PC_RENDER_EVERY` frames (300) each part writes a line of counts. What was refused, and why, is in the first and the last line.
* `LARP_PC_RENDER_TIMES=1`: the card's own time for each program, target and kind of work (`clock.rs`); `=2` names more.
* `shot` also writes `<shot>-list.txt`: each draw and dispatch with its programs and what was bound, the order the lists ran in (`RAN`) and what was
  left out (`LEFT OUT`). `t2.5=` is entry 5 of the table in slot 2; `n2.5=` one a program takes by its number alone; `w6=` the engine's word 6 of a dispatch.
* `LARP_PC_RENDER_LOOK=<hash>+<hash>` with a `shot`: `<shot>-look.txt` says from where in the engine such a program was called (`called from`), and has
  the buffers it read, word by word; `<shot>-tex<n>.bin` is each
  of our textures it named, whole: `HTEX`, then width, height, depth, format, bytes of a row and rows as words, then the rows.
  Its buffers are there as they were right behind the call, in `<shot>-<program>-<entry>.buf`.
  The word `rays` among the hashes keeps all that rays can hit: each list of instances (`-top-<address>.bin`, 64 bytes an instance), every
  structure's line (`-structures.txt`; behind them a line for each with triangles that are not solid: whether it has micromaps or why not, and what its
  materials say), what became of each since the start (`-past.txt`), which way every triangle faces (`-corners.bin`) and
  where each structure's are (`-places.bin`).
* `LARP_D3D12_DRED=1`: when the card is lost, the host's failure line says which command of which of our lists it was at, by name (`crash.rs`:
  a marker in front of every draw, dispatch and build), and the address it could not read, if it kept one, with what lies there and what went
  lately. (Windows' system log has the driver's own record beside it, source `nvlddmkm`: the same `ESR` address in two losses is the same
  instruction.) With it the lists of instances are also gone through on the processor, slowly, and the first bad instance of each kind is
  written down.
* The scene runner's `shot` also asks for a contact sheet, once its picture is written (`sheet.rs`; it holds the game up for a second or two, and after
  more than a second DLSS begins anew: a picture of the first frames after that has every second column without samples of its own): `<shot>-targets1.bmp` and on, every texture we draw into in a tile of 320 x
  180 with its number, and `<shot>-targets.txt` with size, format, least, greatest and mean value and texels that are no numbers. The first
  tile that is wrong names the pass to look at.

* Scenes (`docs/scenes/test-spot.txt`): `camera X Y Z PITCH HEADING` takes the picture from a camera of the scene's own, so that two builds or
  this renderer and the old path can be compared texel by texel; `ready S` waits until every pipeline asked for is made. The title's idle camera is
  sent away while a scene runs, and time is not stopped while the title saves.
* **Pads, keys and mouse always reach the title, in a test too.** Whoever sits there can take over: from the first touch to ten seconds after the
  last the scene lets go of its camera, of time and of the player, and the title does not end before a minute without a touch. The log has `the
  player takes the controls` and `has left the controls`; what is measured or pictured in between is not compared.
  Ten seconds after the last touch the scene goes back to its place, its time of day and the title's camera (`scene: back to`), and goes on from there;
  a wait begins again.

## Switches

| switch | |
|---|---|
| `LARP_PC_RENDER_PACK=<file>` | the finished programs, with the list of the engine's pipelines beside them (`.pipelines`); without it `render.pack` beside the program |
| `LARP_PC_RENDER_COMPILE=<threads>` | compiles every pipeline that is not kept yet, and ends; the title does not run |
| `LARP_PC_RENDER_PREPARE=0` | the start does not look whether pipelines are missing, and compiles none before play |
| `LARP_PC_RENDER_KEEP=0` | compiled pipelines are neither kept nor used from disk |
| `LARP_PC_RENDER_BESIDE=0` | a draw that misses a pipeline has only that one made, not those it was drawn with side by side in earlier runs |
| `LARP_PC_RENDER_PIPELINES=<n>` | so many pipeline states stay at the most, whatever memory the PC has (few of them: a test of taking away and making again) |
| `LARP_PC_RENDER_LEARN=0` | tells the driver every second that what it learnt about the programs is of no use any more, so that it compiles none again beside the game (`driver.rs`) |
| `LARP_PC_SCALE=<0.2 to 1>` | how much of the output's width and height the title draws itself under its own upscaler (`scale.rs`); unset is 1, every pixel (the title's own number is two thirds) |
| `LARP_VSYNC=1` | every present waits for the screen's refresh |
| `LARP_REFLEX_PACE=driver`, `=none` | with Reflex on: the driver's sleep before a game tick, or none, in the place of our own wait ("Reflex") |
| `LARP_REFLEX_LEAD=0` | our wait goes by the engine's threads alone, not by the card |
| `LARP_REFLEX_STANDS_US=<n>` | how long the card, or the render thread, may stand in a frame for the input to be younger (400) |
| `LARP_REFLEX_TRACE=1` | every frame's numbers in the log, and the card is looked at whoever paces |
| `LARP_NO_TEARING=1` | presents are left to the desktop, which shows them with the refresh |
| `LARP_PERF_OVERLAY=simple`, `=full` | the figures (F9) are there from the start |
| `LARP_ANISO=<0 to 16>`, `LARP_ANISO_ALL=1` | samples for surfaces seen at a slant (16); also for samplers that only mix two levels |
| `LARP_MIP_BIAS=auto-soft`, `=<levels>` | textures one level softer than the engine asks for while the picture is enlarged; so many levels more or less. Without it they are as sharp as the engine asks for, which is what DLSS wants |
| `LARP_SECONDARY_MIP_BIAS=0` | what the engine asks for while the picture is enlarged is not looked at (textures a level or two too soft) |
| `LARP_PC_RENDER_WAIT=0` | a draw whose pipeline is not made yet is left out instead of waiting up to 5 s |
| `LARP_RAW_SHADOWS=0`, `=sun` | the shadows stay as the title smooths them while Ray Reconstruction makes the picture; only the sun's do not |
| `LARP_SUN_LEAF_SHADOWS=0` | near leaves throw the shadow of their whole triangles there |
| `LARP_PC_RENDER_RAYS=0` | no structures for rays are built: all are empty |
| `LARP_PC_RENDER_MICROMAPS=0` | the card is not told where leaves and fences have holes: rays ask the program at each |
| `LARP_MIRROR_LEAVES=0` | a reflected ray goes through as few holes in leaves as on a console, takes the next leaf whole, and reads the pictures as coarse |
| `LARP_MIRROR_LEVELS=<0 to 4>` | the pictures on things in mirrors so many levels finer than the title's, not as fine as the finished picture shows them; 0 is the title's own |
| `LARP_MIRROR_TREES=<times>` | how many times as far as in the title rays meet real trees, not simplified ones (4; 1 is the title's own, 16 the most) |
| `LARP_PC_RENDER_COPIES=0` | whoever unlocks a big buffer copies it to the card |
| `LARP_PC_RENDER_WRITTEN=0` | the buffers of the rays' scene are copied whole, not only what the engine wrote of them (`written.rs`) |
| `LARP_PC_RAY_SCENE_AHEAD=0`, `=turns` | the engine's step that goes through what rays can hit waits for each thing's memory (`engine/ray_scene.rs`); in every second frame only, and the log tells both apart |
| `LARP_PC_BESIDE=<number>` | which of the title's passes are computed beside its drawing, a bit each (`0xFFFF` all, `0` none; the title's is `0xDE4F`); only with `LARP_SUBRENDER_WORKERS=5` or `LARP_PC_BESIDE_SHARED=1` (`engine/beside.rs`) |
| `LARP_PC_BESIDE_SHARED=1` | with more than five recording threads: they share contexts for the compute queues, so that passes are computed beside the drawing there too (`engine/beside_shared.rs`) |
| `LARP_PC_JOB_WORKERS=8x8` | how many workers the engine's two pools have, 8 and 5 of its own (`engine/jobs.rs`) |
| `LARP_PC_CHIPS=any` | on a processor of two chips the threads go wherever Windows has room, as before; else the update thread and the workers have the second chip once the world is drawn, and all others the first. `one`, `two` (the other way round) and `swapped` (the default where each chip has 16 threads) name a place (`engine/turns.rs`) |
| `LARP_PC_TURNS=[<seconds>[+<after>]:]<way>/<way>` | ways to spread the engine's threads over the processor, by turns: `usual`, `workers=8x8`, `chips=any`, `one`, `two`, `swapped`, `barriers=draws`, `dispatches`, `every` (each of these waits on the card for all before it), `beside=off` (nothing of the engine's is computed beside its drawing), `old=waits`, `lists`, `depth`, `end`, `all` (as `LARP_PC_RENDER_EXACT_WAITS=0`, `LARP_PC_RENDER_LEAN_LISTS=0`, `LARP_PC_RENDER_HAND_ALL=1` and without `LARP_PC_RENDER_OVERLAP` for as long as the turn is); the log tells what the frames of each took (`engine/turns.rs`) |
| `LARP_PC_JOB_TRACE=<file>[,<seconds>[,<frames>]]` | every job, wait and wake of the engine's threads for so many frames (40), so long (90) after the world was first drawn, in a file (`engine/job_trace.rs`; about 0.5 MB a frame) |
| `LARP_PC_RENDER_TAPE=0`, `=2` | whoever records a job makes the driver's calls (and asks it for the size of each update of a structure); every list goes over a tape, for tests |
| `LARP_PC_RENDER_TIMES=1`, `=2` | the card's clock |
| `LARP_PC_RENDER_TIMES_NAMED=<n>` | how many kinds of work it names (36, and 14 kinds of draws) |
| `LARP_PC_RENDER_EXACT_WAITS=0` | every wait the engine asks for is one for everything |
| `LARP_PC_RENDER_HAND_ALL=1` | a depth texture shaders write is copied to its twins whole each time, also in front of programs that write all of it ("Barriers") |
| `LARP_PC_RENDER_ROWS_ALL=1` | whatever the card writes into plain rows goes to the title's memory at the frame's end, whether anybody there can read it or not ("What the processor reads") |
| `LARP_PC_RENDER_RINGS=0` | the bounds of the particles stay in the title's memory, across the bus |
| `LARP_PC_RENDER_OVERLAP=1` | Ray Reconstruction and what follows it in a frame run beside the next frame ("Present"); `says`: and the log has all that stands in the way; a folder: and files of what the lists touch |
| `LARP_PC_RENDER_RUNS_ON=0` | with it: the engine begins a frame only when the card is done with all of the one before the last, its end too |
| `LARP_MESH_TRIM=0` | mesh programs hand on what no pixel program reads ("Outputs that nothing reads"); `all`: also those of which the card holds eight and more leave it out |
| `LARP_MESH_PACK=0` | mesh programs hand on values of 16 bits in 32 |
| `LARP_PC_RENDER_TITLES=1`, `=<hash>+<hash>` | the translations run in the place of the compute and pixel programs we wrote ourselves, all or these ("A program both ways") |
| `LARP_NATIVE_MESHES=0` | the translations run in the place of the mesh programs written by hand ("Mesh programs written by hand") |
| `LARP_PC_RENDER_LEAN_LISTS=0` | a list for graphics begins with a wait for everything again, though the one before it ended with one, and textures go home and back where the engine only splits a list |
| `LARP_PC_RENDER_CACHED_CHECK=1` | looks for what the engine wrote into memory it shares with the card and never said it is done with (slow) |
| `LARP_PC_RENDER_LOOK=<hash>+<hash>+rays` | with a `shot`: what these programs were given, word by word, what they wrote, and all that rays can hit |
| `LARP_PC_RENDER_LOOK=scene` | with a `shot`: which structures there are for rays, of how many triangles (`-structures.txt`), and the lists of what stands where (`-top-….bin`): some hundred KiB, where `rays` keeps all of their memory |
| `LARP_D3D12_DEBUG=1` | the debug layer of Direct3D (very slow) |
| `LARP_D3D12_DRED=1` | when the card is lost: which command of which list it was at, by name; every instance of a ray list is looked at (slow) |
| `LARP_PATH_HAZE=0` | what is mirrored lies in no haze |
| `LARP_PATH_TELL=1` | the log says what windows mirror of the ground: material, place, colour, and what lies under it |
| `LARP_PC_RENDER_SWAP=<folder>` | `<hash>.<stage>.dxil` in it run in the place of the pack's |
| `LARP_PC_RENDER_EVERY=<frames>` | how often the counts are logged |
| `LARP_PC_RENDER_LATE_FILES=<ms>` | every texture of the files comes so much later (to find work that does not wait for one) |
| `LARP_PC_RENDER_LATE_FRAMES=<ms>` | the data of every frame is copied so much later (to find work that does not wait for it) |
| `LARP_PC_RENDER_LOOKS=1` | while a long frame goes on, the log gets the stacks of all threads ("Long frames") |
| `LARP_PC_RENDER_WATCH=<width>x<height>x<format>` | logs every call, in every frame, that writes a texture of this size and format of the card's |

## Its neighbours

| | |
|---|---|
| `system/window.rs` | the window; it hears how large the pictures are |
| `system/memory.rs`, `streamed.rs` | the game's memory; the renderer hears of memory before it goes back (`memory_goes`), and lends the engine's own allocator for the device's few structures |
| `system/files.rs`, `reads.rs` | reads into textures (`landing`, `landed`) |
| `system/ending.rs` | the end when the card is lost, with what is known of it (`crash.rs`) |
| `engine/textures.rs` | the engine's streaming of textures, which names them by handles (`handles.rs`) |
| `frames.rs` | which frame it is, how long one takes at least, what the log says about them |
| `pictures.rs` | pictures of the window for whoever asks |
| `libraries.rs` | what the game asks of the console's graphics libraries: the device, sizes of structures, the few that have a meaning here |
| `driver_profile.rs` | NVIDIA's profile for the program: room for all of its shaders; how busy the card is |
| `src/panels/` | what of ours lies over a picture |

## Not done yet

* DLSS, frame generation and ray reconstruction in our lists.
* HDR on a screen that has it: only the shader is tested, and the engine is told that there is none.
