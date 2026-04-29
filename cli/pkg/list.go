package pkg

import (
	"context"
	"encoding/base64"
	"encoding/json"
	"fmt"
	"github.com/ente-io/cli/internal/api"
	"github.com/ente-io/cli/pkg/model"
	"log"
	"os"
	"time"
)

// ListedFile is the public-facing JSON shape emitted by the list command.
// It hides crypto-internal fields (Key, FileNonce, ThumbnailNonce) and surfaces
// only what's useful for scripting: identity, content hash for dedup checks,
// timestamps, type, size, and optional caption/location.
type ListedFile struct {
	ID               int64    `json:"id"`
	OwnerID          int64    `json:"ownerID"`
	Title            string   `json:"title"`
	FileType         string   `json:"fileType"`
	FileSize         int64    `json:"fileSize,omitempty"`
	Hash             *string  `json:"hash,omitempty"`
	CreationTime     string   `json:"creationTime,omitempty"`     // RFC3339
	ModificationTime string   `json:"modificationTime,omitempty"` // RFC3339
	LastUpdateTime   int64    `json:"lastUpdateTime,omitempty"`   // microseconds since epoch
	Caption          *string  `json:"caption,omitempty"`
	Latitude         *float64 `json:"latitude,omitempty"`
	Longitude        *float64 `json:"longitude,omitempty"`
}

// List fetches encrypted metadata for every account, decrypts it locally, and
// writes one JSON object per file to stdout. No file content is downloaded.
//
// Mirrors the structure of Export(), but the per-account work calls
// listRefreshMetadata + dumpListedFiles instead of the full SyncAccount path —
// no folder creation, no file-byte downloads, no disk writes.
func (c *ClICtrl) List(filter model.Filter) error {
	accounts, err := c.GetAccounts(context.Background())
	if err != nil {
		return err
	}
	if len(accounts) == 0 {
		fmt.Fprintln(os.Stderr, "No accounts. Add an account using `account add` cmd")
		return nil
	}

	for _, account := range accounts {
		log.SetPrefix(fmt.Sprintf("[%s-%s] ", account.App, account.Email))
		if filter.SkipAccount(account.Email) {
			log.Printf("Skip account %s: account is excluded by filter", account.Email)
			continue
		}
		if account.App == api.AppAuth {
			// list is photos-only; auth accounts have no file metadata to surface
			continue
		}
		log.Println("Refreshing metadata from server (can take several minutes for large libraries)")
		if err := c.listRefreshMetadata(account, filter); err != nil {
			return err
		}
		log.Println("Metadata sync complete; writing JSON to stdout")
		if err := c.dumpListedFiles(account, filter); err != nil {
			return err
		}
	}
	return nil
}

// listRefreshMetadata pulls album and file metadata from the museum server and
// stores decrypted records in the local bbolt cache. Equivalent to the metadata
// half of SyncAccount, with file download and folder creation omitted.
func (c *ClICtrl) listRefreshMetadata(account model.Account, filter model.Filter) error {
	secretInfo, err := c.KeyHolder.LoadSecrets(account)
	if err != nil {
		return err
	}
	ctx := c.buildRequestContext(context.Background(), account, filter)
	if err := createDataBuckets(c.DB, account); err != nil {
		return err
	}
	c.Client.AddToken(account.AccountKey(), base64.URLEncoding.EncodeToString(secretInfo.Token))
	if err := c.fetchRemoteCollections(ctx); err != nil {
		return fmt.Errorf("fetch collections: %w", err)
	}
	if err := c.fetchRemoteFiles(ctx); err != nil {
		return fmt.Errorf("fetch file metadata: %w", err)
	}
	return nil
}

// dumpListedFiles reads decrypted file metadata from the local cache and emits
// one ListedFile JSON object per line on stdout. Records whose metadata is
// missing required fields are skipped rather than aborting the whole stream —
// the model.RemoteFile getters panic on missing title/fileType/creationTime/
// modificationTime, and one bad record shouldn't lose the rest of the library.
func (c *ClICtrl) dumpListedFiles(account model.Account, filter model.Filter) error {
	ctx := c.buildRequestContext(context.Background(), account, filter)
	files, err := c.getRemoteFiles(ctx)
	if err != nil {
		return err
	}
	enc := json.NewEncoder(os.Stdout)
	emitted, skipped := 0, 0
	for _, f := range files {
		if encodeListedFile(enc, f) {
			emitted++
		} else {
			skipped++
		}
	}
	if skipped > 0 {
		log.Printf("Wrote %d files (%d skipped due to malformed metadata)", emitted, skipped)
	} else {
		log.Printf("Wrote %d files", emitted)
	}
	return nil
}

// encodeListedFile writes one file's metadata as a JSON line. Returns false
// (and logs the offender's ID) if the model getters panic on missing fields,
// or if JSON encoding itself fails.
func encodeListedFile(enc *json.Encoder, f model.RemoteFile) (ok bool) {
	defer func() {
		if r := recover(); r != nil {
			log.Printf("Skipping file ID %d: %v", f.ID, r)
			ok = false
		}
	}()
	if err := enc.Encode(remoteFileToListed(f)); err != nil {
		log.Printf("Failed to encode file ID %d: %v", f.ID, err)
		return false
	}
	return true
}

func remoteFileToListed(f model.RemoteFile) ListedFile {
	out := ListedFile{
		ID:               f.ID,
		OwnerID:          f.OwnerID,
		FileSize:         f.Info.FileSize,
		LastUpdateTime:   f.LastUpdateTime,
		Title:            f.GetTitle(),
		FileType:         fileTypeString(f.GetFileType()),
		CreationTime:     f.GetCreationTime().UTC().Format(time.RFC3339),
		ModificationTime: f.GetModificationTime().UTC().Format(time.RFC3339),
	}
	if hash := f.GetFileHash(); hash != nil {
		out.Hash = hash
	}
	if caption := f.GetCaption(); caption != nil {
		out.Caption = caption
	}
	if loc := f.GetLatlong(); loc != nil {
		lat, long := loc.Latitude, loc.Longitude
		out.Latitude = &lat
		out.Longitude = &long
	}
	return out
}

func fileTypeString(t model.FileType) string {
	switch t {
	case model.Image:
		return "image"
	case model.Video:
		return "video"
	case model.LivePhoto:
		return "livePhoto"
	default:
		return "unknown"
	}
}
