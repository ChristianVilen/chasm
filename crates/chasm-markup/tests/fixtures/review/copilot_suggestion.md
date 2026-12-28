`_itemElements` holds `QuickPickItemElement`s, whose `item` is always set and is never a separator, so `!element.item ||` can't be true.

```suggestion
				const supportIcons = supportsIcons(element.item);
```
