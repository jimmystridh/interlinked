// clang -fobjc-arc -framework AppKit tests/menu.m -o /tmp/interlinked-menu-test
#import "../menu.m"
#import "../updates.m"

void interlinked_local_update(__unused const char *repo, __unused const char *sha) { abort(); }
#include <assert.h>

void interlinked_menu_event(__unused uint64_t tag) { abort(); }

static bool check(void *context, NSInteger command) {
    int *step = context;
    switch ((*step)++) {
    case 0: {
        interlinked_menu(true, true, false, false, 2, 1, 3);
        assert(owner.item.button.image.isTemplate);
        NSBitmapImageRep *icon = [NSBitmapImageRep imageRepWithData:owner.item.button.image.TIFFRepresentation];
        NSInteger y = icon.pixelsHigh / 2;
        assert([icon colorAtX:icon.pixelsWide / 12 y:y].alphaComponent > 0.6);
        assert([icon colorAtX:icon.pixelsWide / 6 y:y].alphaComponent < 0.4);
        assert(![owner.item.menu itemWithTag:3].enabled);
        assert(![owner.item.menu itemWithTag:2].enabled);
        assert([[owner.item.menu itemAtIndex:3].title hasSuffix:@"3"]);
        break;
    }
    case 1:
        interlinked_menu(true, true, false, false, 0, 0, 0);
        assert([owner.item.menu itemWithTag:3].enabled);
        [owner.item.menu performActionForItemAtIndex:6];
        break;
    case 2:
        assert(command == 2);
        interlinked_menu(true, true, false, true, 0, 0, 0);
        assert([[owner.item.menu itemWithTag:2].title hasPrefix:@"Resume"]);
        return false;
    }
    return true;
}

int main(void) {
    int step = 0;
    interlinked_agent_loop(&step, check);
    assert(step == 3 && !owner);
}
