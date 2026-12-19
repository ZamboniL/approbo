# Code review of your changes

The reviewer went through your diff hunk by hunk. The review changed nothing in your files or in git: every change it asks for is yours to make. Keep the approved hunks as they are. Undo or redo each rejected hunk as its reason says, and if you already committed it, commit the fix too. Address everything below.

Summary: 1 approved, 3 rejected, 0 commented, 1 asked about, 1 not reviewed yet.

## General feedback

be careful

## Rejected (still in your code: undo or redo each as its reason says)

### `src/a.rs` (1 of 2 hunks)

Hunk 1/2 @@ -1,5 +1,5 @@

```diff
 a
-b
+B
 c
 d
 e
```

**Why it was rejected:** keep b lowercase

### `new/b.txt` (renamed from `old/b.txt`) (whole file)

The move is rejected too: put the file back at `old/b.txt`, unless the reason says otherwise.

**Why the file was rejected:** don't move it

@@ -1,2 +1,2 @@

```diff
 one
-two
+2
```

### `d.txt` (whole file)

@@ -1,1 +1,1 @@

```diff
-x
+y
```

**Why it was rejected:** (no reason given; reconsider the approach)

## Comments (adjust as asked)

### `c.md` (whole file, all 2 hunks)

**About the whole file:** add docs

Hunk 1/2 @@ -1,5 +1,5 @@ (approved)

```diff
 a
-b
+B
 c
 d
 e
```

**On line 2:** why ```this```?
```diff
-b
+B
```

Hunk 2/2 @@ -9,5 +9,6 @@ (not reviewed yet)

```diff
 i
 j
 k
-l
+L
 m
+n
```

**On line 9:** check
```diff
 i
```

## Questions (answer them in your reply; don't change the code for these unless the answer shows it's wrong)

### `src/a.rs` (1 of 2 hunks)

Hunk 2/2 @@ -9,5 +9,6 @@

```diff
 i
 j
 k
-l
+L
 m
+n
```

**Question:** why not l2?

To show an answer right under its question in the reviewer's next review, also record it on the question's lines: `approbo note PATH:LINE "your answer"`.

