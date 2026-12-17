# Klondike solitaire

Run these commands from the WasmVeneer repository root.

```powershell
cargo run -- build examples/klondike/klondike.vn -o examples/klondike/klondike.wasm
python -m http.server 8765 --bind 127.0.0.1 --directory examples/klondike
```

Open [the game](http://127.0.0.1:8765). Click or tap the stock to draw one card. Drag an exposed card or run, or select it and then select a destination. Build the tableau downward in alternating colors, and start empty columns with kings. Build the four foundations from ace to king by suit.

WasmVeneer handles the deal, moves, undo history, pointer interaction, and drawing commands. The browser host loads the module, forwards pointer coordinates, and draws rounded rectangles and text on Canvas 2D.

In the game source, `layout` assigns memory for the board, undo history, and labels. Records describe the pile headers and card slots. The standard library’s `Bits` type names the card ID and face-down flag within one byte, and an enum with an exhaustive `match` dispatches pointer events.

```powershell
cargo run -- test examples/klondike/klondike.vn
```
