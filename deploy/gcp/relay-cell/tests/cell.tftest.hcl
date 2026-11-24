mock_provider "google" {}

variables {
  project_id          = "ruca-fixture"
  region              = "us-central1"
  zone                = "us-central1-a"
  cell_id             = "west"
  director_hostname   = "relay.example.test"
  hostname            = "west.relay.example.test"
  network             = "relay-vpc"
  subnetwork          = "relay-us"
  allowed_ipv4_cidrs  = ["192.0.2.0/24"]
  debian_image        = "debian-12-bookworm-v20260101"
  artifact_repository = "relay"
  image_name          = "ruca-cloud"
  image_digest        = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
  host_jwt_issuer     = "https://auth.example.test"
  host_jwt_audience   = "orca-relay"
  secret_versions = {
    jwks        = "issuer/versions/2", director = "west-director/versions/5"
    certificate = "west-cert/versions/3", private_key = "west-key/versions/4"
  }
}

run "one_managed_cell" {
  command = plan
  assert {
    condition     = local.image == "us-central1-docker.pkg.dev/ruca-fixture/relay/ruca-cloud@sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
    error_message = "The VM must pull the exact image in the requested repository."
  }
  assert {
    condition     = google_compute_disk.state.deletion_policy == "ABANDON" && google_compute_instance.cell.attached_disk[0].device_name == "ruca-state" && google_compute_instance.cell.zone == google_compute_disk.state.zone
    error_message = "The replacement VM must use the retained zonal state disk."
  }
  assert {
    condition     = google_compute_instance.cell.network_interface[0].subnetwork == "projects/ruca-fixture/regions/us-central1/subnetworks/relay-us" && one(google_compute_firewall.tls.allow).ports == tolist(["443"]) && google_compute_firewall.tls.source_ranges == toset(["192.0.2.0/24"])
    error_message = "Use the specified subnet, source networks and HTTPS port."
  }
  assert {
    condition     = length(google_secret_manager_secret_iam_member.read) == 4 && alltrue([for binding in google_secret_manager_secret_iam_member.read : binding.role == "roles/secretmanager.secretAccessor"]) && google_artifact_registry_repository_iam_member.pull.repository == "relay"
    error_message = "The VM needs exactly the listed secret and repository bindings."
  }
}

run "tag_is_insufficient" {
  command = plan
  variables { image_digest = "latest" }
  expect_failures = [var.image_digest]
}

run "reject_cross_region_disk" {
  command = plan
  variables { zone = "asia-east2-a" }
  expect_failures = [google_compute_disk.state]
}

run "reject_invalid_probe_origin" {
  command = plan
  variables { hostname = "west.other.example.test" }
  expect_failures = [google_compute_instance.cell]
}

run "reject_unpinned_secret" {
  command = plan
  variables {
    secret_versions = {
      jwks        = "issuer/versions/latest", director = "west-director/versions/5"
      certificate = "west-cert/versions/3", private_key = "west-key/versions/4"
    }
  }
  expect_failures = [var.secret_versions]
}

run "reject_cross_project_network_path" {
  command = plan
  variables { network = "projects/other-project/global/networks/outside" }
  expect_failures = [var.network]
}
