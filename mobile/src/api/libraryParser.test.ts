import { describe, it } from 'node:test'
import assert from 'node:assert/strict'
import { parseLibraryBrowseResponse } from './libraryParser.ts'

describe('parseLibraryBrowseResponse', () => {
  it('extracts Grid and MusicShelf items even when unexpected ItemSection, Carousel or Message nodes are present', () => {
    const page = {
      contents: {
        item: () => ({
          tabs: [
            {
              selected: true,
              content: {
                type: 'SectionList',
                contents: [
                  { type: 'Message', text: 'New library feature' },
                  {
                    type: 'MusicCarouselShelf',
                    contents: [{ type: 'MusicTwoRowItem', id: 'VL_RECENT' }],
                  },
                  {
                    type: 'ItemSection',
                    contents: [
                      {
                        type: 'Grid',
                        items: [
                          { type: 'MusicTwoRowItem', id: 'VLLM' },
                          { type: 'MusicTwoRowItem', id: 'VLPL1' },
                          { type: 'ContinuationItem', endpoint: { payload: { token: 'cont_token_1' } } },
                        ],
                      },
                    ],
                  },
                ],
              },
            },
          ],
        }),
      },
    }

    const parsed = parseLibraryBrowseResponse(page)
    assert.deepEqual(parsed.rawItems.map(x => x.id), ['VL_RECENT', 'VLLM', 'VLPL1'])
    assert.equal(parsed.continuation, 'cont_token_1')
  })

  it('parses single GridContinuation / MusicShelfContinuation object without assuming an array', () => {
    const contPage = {
      continuation_contents: {
        type: 'GridContinuation',
        items: [
          { type: 'MusicTwoRowItem', id: 'VLPL2' },
          { type: 'MusicTwoRowItem', id: 'MPREb_1' },
        ],
        continuation: 'cont_token_2',
      },
    }

    const parsed = parseLibraryBrowseResponse(contPage)
    assert.deepEqual(parsed.rawItems.map(x => x.id), ['VLPL2', 'MPREb_1'])
    assert.equal(parsed.continuation, 'cont_token_2')
  })

  it('handles AppendContinuationItemsAction responses safely', () => {
    const actionPage = {
      on_response_received_actions: [
        {
          type: 'AppendContinuationItemsAction',
          contents: [
            { type: 'MusicTwoRowItem', id: 'VLPL3' },
            { type: 'ContinuationItem', endpoint: { payload: { token: 'cont_token_3' } } },
          ],
        },
      ],
    }

    const parsed = parseLibraryBrowseResponse(actionPage)
    assert.deepEqual(parsed.rawItems.map(x => x.id), ['VLPL3'])
    assert.equal(parsed.continuation, 'cont_token_3')
  })
})
